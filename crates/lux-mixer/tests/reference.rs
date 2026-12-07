//! Mixer-vs-reference property test (05 §21): random documents (nested groups up to depth 4,
//! ≤ 16 strips, every blend mode, buses with pre/post sends and all accumulation modes, mutes,
//! live gains) run through compile + `MixerRt`, compared with a direct interpreter of the
//! document built on the scalar blend reference `lux_render::blend::blend_pixel`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use lux_mixer::model::{BusInputMode, ChannelStrip, MixerDoc, Send, SendTap, Track, TrackKind};
use lux_render::BlendMode;
use lux_render::blend::blend_pixel;
use proptest::prelude::*;

const PIXELS: usize = 3;
const MAX_DEPTH: usize = 4;

#[derive(Clone, Debug)]
struct StripSpec {
    mode: usize,
    opacity: f32,
    intensity: f32,
    mute: bool,
}

#[derive(Clone, Debug)]
struct NodeSpec {
    group: bool,
    parent_pick: usize,
    strip: StripSpec,
    px: Vec<Px>,
    sends: Vec<Option<(f32, bool)>>,
}

#[derive(Clone, Debug)]
struct BusSpec {
    input: usize,
    strip: StripSpec,
}

fn strip_spec() -> impl Strategy<Value = StripSpec> {
    (
        0..BlendMode::ALL.len(),
        prop_oneof![Just(1.0f32), Just(0.0), 0.0f32..=1.0],
        prop_oneof![Just(1.0f32), 0.0f32..=2.0],
        prop::bool::weighted(0.15),
    )
        .prop_map(|(mode, opacity, intensity, mute)| StripSpec {
            mode,
            opacity,
            intensity,
            mute,
        })
}

fn pixel_spec() -> impl Strategy<Value = Px> {
    (
        prop::array::uniform4(0.0f32..=2.0),
        prop_oneof![Just(1.0f32), Just(0.0), 0.0f32..=1.0],
    )
        .prop_map(|(c, a)| [c[0] * a, c[1] * a, c[2] * a, c[3] * a, a])
}

fn node_spec(buses: usize) -> impl Strategy<Value = NodeSpec> {
    (
        prop::bool::weighted(0.3),
        any::<usize>(),
        strip_spec(),
        prop::collection::vec(pixel_spec(), PIXELS),
        prop::collection::vec(
            prop::option::weighted(0.3, (0.0f32..=1.0, any::<bool>())),
            buses,
        ),
    )
        .prop_map(|(group, parent_pick, strip, px, sends)| NodeSpec {
            group,
            parent_pick,
            strip,
            px,
            sends,
        })
}

fn scenario() -> impl Strategy<Value = (Vec<NodeSpec>, Vec<BusSpec>, f32)> {
    (0usize..=2).prop_flat_map(|nb| {
        (
            prop::collection::vec(node_spec(nb), 1..=(16 - nb)),
            prop::collection::vec(
                (0usize..3, strip_spec()).prop_map(|(input, strip)| BusSpec { input, strip }),
                nb,
            ),
            prop_oneof![Just(1.0f32), 0.0f32..=1.0],
        )
    })
}

const INPUTS: [BusInputMode; 3] = [BusInputMode::Add, BusInputMode::Max, BusInputMode::Over];

fn apply(m: &mut ChannelStrip, s: &StripSpec) {
    m.blend = BlendMode::ALL[s.mode];
    m.opacity = s.opacity;
    m.intensity = s.intensity;
    m.mute = s.mute;
}

/// The built document plus the tree the reference walks.
struct Built {
    doc: MixerDoc,
    children: Vec<Vec<usize>>,
    top: Vec<usize>,
}

fn build(nodes: &[NodeSpec], buses: &[BusSpec], gm: f32) -> Built {
    let mut doc = MixerDoc::default();
    let bus_ids: Vec<_> = (0..buses.len())
        .map(|b| add_bus(&mut doc, b as u128 + 1))
        .collect();
    for (b, spec) in bus_ids.iter().zip(buses) {
        let bus = doc.buses.get_mut(b).expect("bus");
        bus.input = INPUTS[spec.input];
        apply(&mut bus.mixer, &spec.strip);
    }
    doc.master.intensity = gm;
    // Parents: an earlier group whose depth leaves room, or the top level.
    let mut depth = vec![0usize; nodes.len()];
    let mut parent = vec![None; nodes.len()];
    for (i, n) in nodes.iter().enumerate() {
        let candidates: Vec<usize> = (0..i)
            .filter(|&j| nodes[j].group && depth[j] + 1 < MAX_DEPTH)
            .collect();
        let pick = n.parent_pick % (candidates.len() + 1);
        if pick < candidates.len() {
            parent[i] = Some(candidates[pick]);
            depth[i] = depth[candidates[pick]] + 1;
        }
    }
    let mut children = vec![Vec::new(); nodes.len()];
    let mut top = Vec::new();
    for (i, p) in parent.iter().enumerate() {
        match p {
            Some(p) => children[*p].push(i),
            None => top.push(i),
        }
    }
    for (i, n) in nodes.iter().enumerate() {
        let id = i as u128 + 1;
        let mut t: Track = if n.group {
            group(
                id,
                &children[i]
                    .iter()
                    .map(|c| *c as u128 + 1)
                    .collect::<Vec<_>>(),
            )
        } else {
            content(id)
        };
        if !n.group {
            t.kind = TrackKind::Content;
        }
        apply(&mut t.mixer, &n.strip);
        for (b, send) in bus_ids.iter().zip(&n.sends) {
            if let Some((amount, pre)) = send {
                t.sends.insert(
                    *b,
                    Send {
                        amount: *amount,
                        tap: if *pre { SendTap::Pre } else { SendTap::Post },
                        enabled: true,
                    },
                );
            }
        }
        doc.tracks.insert(t.id, t);
    }
    doc.track_order = top.iter().map(|i| tid(*i as u128 + 1)).collect();
    Built { doc, children, top }
}

type Img = Vec<Px>;

/// Blends into a lazily created accumulator. A zero-opacity layer is the identity and leaves an
/// untouched accumulator untouched: a group (or bus) nothing reached is absent, not a
/// transparent layer (which would matter for the Mask modes).
fn blend_img(mode: BlendMode, dst: &mut Option<Img>, src: &Img, o: f32, g: f32) {
    if o <= 0.0 {
        return;
    }
    let d = dst.get_or_insert_with(|| vec![[0.0; 5]; PIXELS]);
    for (d, s) in d.iter_mut().zip(src) {
        *d = blend_pixel(mode, *d, *s, o, g);
    }
}

fn kernel(m: BusInputMode) -> BlendMode {
    match m {
        BusInputMode::Add => BlendMode::Add,
        BusInputMode::Max => BlendMode::Htp,
        BusInputMode::Over => BlendMode::Normal,
    }
}

struct Reference<'a> {
    nodes: &'a [NodeSpec],
    buses: &'a [BusSpec],
    built: &'a Built,
    bus_acc: Vec<Option<Img>>,
}

impl Reference<'_> {
    /// Composites node `i` (and its subtree) into `dst`.
    fn visit(&mut self, i: usize, dst: &mut Option<Img>) {
        let n = &self.nodes[i];
        if n.strip.mute {
            return;
        }
        let src = if n.group {
            let mut acc = None;
            for &c in &self.built.children[i] {
                self.visit(c, &mut acc);
            }
            acc
        } else {
            Some(n.px.clone())
        };
        let Some(src) = src else { return };
        let (o, g) = (n.strip.opacity, n.strip.intensity);
        for (b, send) in n.sends.iter().enumerate() {
            if let Some((amount, pre)) = *send
                && amount > 0.0
            {
                let k = kernel(INPUTS[self.buses[b].input]);
                if pre {
                    blend_img(k, &mut self.bus_acc[b], &src, amount, 1.0);
                } else if o > 0.0 {
                    blend_img(k, &mut self.bus_acc[b], &src, o * amount, g);
                }
            }
        }
        blend_img(BlendMode::ALL[n.strip.mode], dst, &src, o, g);
    }

    fn run(mut self, gm: f32) -> Img {
        let mut master = None;
        for &t in &self.built.top {
            self.visit(t, &mut master);
        }
        for (b, spec) in self.buses.iter().enumerate() {
            if spec.strip.mute {
                continue;
            }
            if let Some(src) = self.bus_acc[b].take() {
                let s = &spec.strip;
                blend_img(
                    BlendMode::ALL[s.mode],
                    &mut master,
                    &src,
                    s.opacity,
                    s.intensity,
                );
            }
        }
        let mut out = master.unwrap_or_else(|| vec![[0.0; 5]; PIXELS]);
        for p in &mut out {
            for c in &mut p[..4] {
                *c = (*c * gm).clamp(0.0, 64.0);
            }
            p[4] = p[4].clamp(0.0, 1.0);
        }
        out
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn mixer_matches_reference((nodes, buses, gm) in scenario()) {
        let built = build(&nodes, &buses, gm);
        let mut h = Harness::new(&built.doc, PIXELS);
        let mut src = Sources::default();
        for (i, n) in nodes.iter().enumerate() {
            if !n.group {
                src.set(h.lookup.clip_instance(tid(i as u128 + 1), 0), &n.px);
            }
        }
        let got = h.run(&mut src);
        let want = Reference {
            nodes: &nodes,
            buses: &buses,
            built: &built,
            bus_acc: vec![None; buses.len()],
        }
        .run(gm);
        for (p, (g, w)) in got.iter().zip(&want).enumerate() {
            for c in 0..5 {
                prop_assert!(
                    (g[c] - w[c]).abs() <= 1e-4 * (1.0 + w[c].abs()),
                    "pixel {} channel {}: mixer {:?} reference {:?}", p, c, g, w
                );
            }
        }
    }
}
