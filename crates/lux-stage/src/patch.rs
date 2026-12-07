//! The PatchTable (03 §12.3): pure patch topology consumed by 04's `compile_output_plan`
//! (errata E4). No protocol bytes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::ControllerId;
use lux_ic::ColorOrder;
use lux_model::doc::output::{Grouping, PortOutput};
use lux_model::doc::patch::StartAddress;
use lux_model::doc::stage::{EmitterId, PortAddressing, PortKind, PortRun, Stage};
use smallvec::SmallVec;

use crate::geometry::{StringSpan, prop_geometry};
use crate::hash::StableHasher;
use crate::pixel_table::{PixelTable, WireLayout};

/// Compiled patch of all enabled controllers in `controller_order`.
#[derive(Clone, Debug, Default)]
pub struct PatchTable {
    /// Controllers; unchanged entries are shared by `Arc` across epochs.
    pub controllers: Box<[Arc<PatchController>]>,
}

/// Patch of one controller.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchController {
    /// Controller id.
    pub id: ControllerId,
    /// Hash of everything below; equal ⇒ 04 may reuse the device plan.
    pub version: u64,
    /// Ports.
    pub ports: Box<[PatchPort]>,
}

/// Patch of one port, in wire order after `reverse` and nulls.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchPort {
    /// Physical port number (`Port.index`).
    pub index: u16,
    /// Kind.
    pub kind: PortKind,
    /// Addressing.
    pub addressing: PortAddressing,
    /// Segments in wire order.
    pub segments: Box<[PatchSegment]>,
    /// Total logical nodes incl. nulls/gaps.
    pub wire_nodes: u32,
    /// String runs of the port with their wire position and start address (09 C.2), in
    /// ascending `node` order (wire order, after `reverse` and truncation). 04 resolves
    /// `StartAddress` from these marks; gaps and nulls have no mark.
    pub runs: Box<[PatchRun]>,
    /// Copied port params.
    pub params: PortParams,
}

/// Wire position of one `PortRun::String` of a port (09 C.2 address resolution input).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PatchRun {
    /// Index of the run in the document `Port.runs`.
    pub run: u32,
    /// Wire offset of the run's first node on the port (after nulls, `reverse`).
    pub node: u32,
    /// Wire nodes of the run (0 when the run produced no nodes).
    pub nodes: u32,
    /// Start address requested in the document.
    pub start: StartAddress,
}

/// Port parameters copied from the document `Port`.
#[derive(Clone, Debug, PartialEq)]
pub struct PortParams {
    /// IC slug.
    pub ic: Option<String>,
    /// Colour order override.
    pub color_order: Option<ColorOrder>,
    /// Grouping.
    pub grouping: Grouping,
    /// 04 payload (brightness, colour profile, power).
    pub output: PortOutput,
}

/// One segment along a port (03 §12.3; `Dmx` arrives in M3).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PatchSegment {
    /// PixelTable range.
    Pixels {
        /// First pixel (in stream order).
        first: u32,
        /// Pixel count.
        len: u32,
        /// +1 / −1.
        step: i8,
        /// Emitter index.
        emitter: u32,
    },
    /// Dark nodes (nulls, gaps, hidden nodes, disabled props).
    Dark {
        /// Node count.
        nodes: u32,
    },
}

impl PatchSegment {
    /// Wire nodes covered by the segment.
    #[must_use]
    pub fn nodes(&self) -> u32 {
        match self {
            Self::Pixels { len, .. } => *len,
            Self::Dark { nodes } => *nodes,
        }
    }

    /// The pixel at stream offset `k` of a `Pixels` segment.
    #[must_use]
    pub fn pixel_at(&self, k: u32) -> Option<u32> {
        match *self {
            Self::Pixels {
                first, len, step, ..
            } if k < len => Some(if step >= 0 { first + k } else { first - k }),
            _ => None,
        }
    }
}

impl PatchTable {
    /// Patch of a controller, if it is enabled and patched.
    #[must_use]
    pub fn controller(&self, id: ControllerId) -> Option<&Arc<PatchController>> {
        self.controllers.iter().find(|c| c.id == id)
    }
}

/// Controllers in patch order: `controller_order` filtered to existing entries (first
/// occurrence wins), then the others in id order.
#[must_use]
pub fn effective_controller_order(stage: &Stage) -> Vec<ControllerId> {
    let mut seen = HashSet::with_capacity(stage.controllers.len());
    let mut out = Vec::with_capacity(stage.controllers.len());
    for id in &stage.controller_order {
        if stage.controllers.contains_key(id) && seen.insert(*id) {
            out.push(*id);
        }
    }
    for id in stage.controllers.keys() {
        if seen.insert(*id) {
            out.push(*id);
        }
    }
    out
}

/// Replication factor of a grouping (nodes the controller drives per sent node).
fn group_factor(g: &Grouping) -> u32 {
    match g {
        Grouping::None => 1,
        Grouping::ControllerGroups(n) | Grouping::ReplicateInStream(n) => u32::from(*n).max(1),
    }
}

/// Appends a segment, merging it with the previous one when contiguous.
fn push_segment(segs: &mut Vec<PatchSegment>, seg: PatchSegment) {
    if seg.nodes() == 0 {
        return;
    }
    let Some(last) = segs.last_mut() else {
        segs.push(seg);
        return;
    };
    match (last, seg) {
        (PatchSegment::Dark { nodes }, PatchSegment::Dark { nodes: more }) => *nodes += more,
        (
            PatchSegment::Pixels {
                first,
                len,
                step,
                emitter,
            },
            PatchSegment::Pixels {
                first: f2,
                len: l2,
                step: s2,
                emitter: e2,
            },
        ) if *emitter == e2 => {
            // Direction implied by the two pieces (single pixels adapt to their neighbour).
            let dir: i64 = if *len > 1 {
                i64::from(*step)
            } else if l2 > 1 {
                i64::from(s2)
            } else {
                i64::from(f2) - i64::from(*first)
            };
            let fits = (dir == 1 || dir == -1)
                && (*len == 1 || i64::from(*step) == dir)
                && (l2 == 1 || i64::from(s2) == dir)
                && i64::from(f2) == i64::from(*first) + dir * i64::from(*len);
            if fits {
                *len += l2;
                *step = if dir > 0 { 1 } else { -1 };
            } else {
                segs.push(seg);
            }
        }
        _ => segs.push(seg),
    }
}

/// Emits the pixels/dark nodes of wire span `[from, to)` of an emitter.
fn wire_segments(segs: &mut Vec<PatchSegment>, wl: &WireLayout, emitter: u32, from: u32, to: u32) {
    let mut at = from;
    let k = wl.runs.partition_point(|r| r.wire_first + r.len <= from);
    for r in wl.runs.iter().skip(k) {
        if r.wire_first >= to {
            break;
        }
        let start = r.wire_first.max(at);
        let end = (r.wire_first + r.len).min(to);
        if start > at {
            push_segment(segs, PatchSegment::Dark { nodes: start - at });
        }
        if end > start {
            push_segment(
                segs,
                PatchSegment::Pixels {
                    first: r.pixel_first + (start - r.wire_first),
                    len: end - start,
                    step: 1,
                    emitter,
                },
            );
        }
        at = at.max(end);
    }
    if to > at {
        push_segment(segs, PatchSegment::Dark { nodes: to - at });
    }
}

/// Reverses a port's segment list (03 §12.4 `port.reverse`).
fn reverse_segments(segs: &[PatchSegment]) -> Vec<PatchSegment> {
    let mut out = Vec::with_capacity(segs.len());
    for s in segs.iter().rev() {
        let flipped = match *s {
            PatchSegment::Pixels {
                first,
                len,
                step,
                emitter,
            } => {
                let last = if step >= 0 {
                    first + len - 1
                } else {
                    first - (len - 1)
                };
                PatchSegment::Pixels {
                    first: last,
                    len,
                    step: -step,
                    emitter,
                }
            }
            other => other,
        };
        push_segment(&mut out, flipped);
    }
    out
}

/// Wire nodes of a segment list.
fn segs_nodes(segs: &[PatchSegment]) -> u32 {
    segs.iter().map(PatchSegment::nodes).sum()
}

/// Keeps the first `limit` nodes of a segment list.
fn truncate_segments(segs: &mut Vec<PatchSegment>, limit: u32) {
    let mut kept = 0u32;
    let mut cut = segs.len();
    for (i, s) in segs.iter_mut().enumerate() {
        let n = s.nodes();
        if kept + n <= limit {
            kept += n;
            continue;
        }
        let rest = limit - kept;
        match s {
            PatchSegment::Pixels { len, .. } => *len = rest,
            PatchSegment::Dark { nodes } => *nodes = rest,
        }
        cut = if rest > 0 { i + 1 } else { i };
        break;
    }
    segs.truncate(cut);
}

fn port_target(c: ControllerId, port: u16) -> String {
    format!("/stage/controllers/{c}/ports/{port}")
}

fn hash_patch_controller(id: ControllerId, ports: &[PatchPort]) -> u64 {
    let mut h = StableHasher::new();
    h.bytes(&id.to_u128().to_le_bytes());
    for p in ports {
        h.u32(u32::from(p.index)).u32(p.wire_nodes);
        // Kinds, addressing and the copied 04 params hash through their stable JSON form.
        let params = serde_json::to_vec(&(
            &p.kind,
            &p.addressing,
            &p.params.ic,
            &p.params.color_order,
            &p.params.grouping,
            &p.params.output,
        ))
        .unwrap_or_default();
        h.bytes(&params);
        h.u32(u32::try_from(p.runs.len()).unwrap_or(u32::MAX));
        for r in &p.runs {
            h.u32(r.run).u32(r.node).u32(r.nodes);
            match r.start {
                StartAddress::Auto => {
                    h.u8(0);
                }
                StartAddress::Pin { universe, channel } => {
                    h.u8(1).u32(u32::from(universe)).u32(u32::from(channel));
                }
            }
        }
        for s in &p.segments {
            match *s {
                PatchSegment::Pixels {
                    first,
                    len,
                    step,
                    emitter,
                } => {
                    h.u8(0).u32(first).u32(len).u8(step as u8).u32(emitter);
                }
                PatchSegment::Dark { nodes } => {
                    h.u8(1).u32(nodes);
                }
            }
        }
    }
    h.finish()
}

/// Compiles the patch (03 §12.4) of all enabled controllers in patch order.
///
/// Diagnostics: `S0801` string patched twice (the later run is dark), `S0802` unpatched strings
/// (info, per prop), `S0803` port over capacity (truncated), `S0804` patched emitter
/// missing/disabled/invalid (a dark placeholder keeps downstream props aligned), `S0810`
/// duplicate port index (later port dropped; was `S0806` in M0, which 09 C.5 reassigns to
/// address overlap), `S0112` feature not supported yet (DMX ports, fixtures).
///
/// Controllers whose result equals their entry in `prev` reuse the previous `Arc`
/// (03 §12.4: 04 recompiles only changed devices).
#[must_use]
pub fn compile_patch(
    stage: &Stage,
    table: &PixelTable,
    prev: Option<&PatchTable>,
) -> (PatchTable, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    // Strings already output by a non-mirror run (S0801) and strings output at all (S0802).
    let mut seen: HashSet<(EmitterId, u16)> = HashSet::new();
    let mut output: HashSet<(EmitterId, u16)> = HashSet::new();
    let mut controllers = Vec::new();
    // String lengths of disabled props, generated on demand for dark placeholders.
    let mut disabled_strings: HashMap<EmitterId, Option<SmallVec<[StringSpan; 4]>>> =
        HashMap::new();

    for cid in effective_controller_order(stage) {
        let Some(c) = stage.controllers.get(&cid) else {
            continue;
        };
        if !c.enabled {
            continue;
        }
        let mut ports: Vec<PatchPort> = Vec::with_capacity(c.ports.len());
        let mut port_indices: HashSet<u16> = HashSet::with_capacity(c.ports.len());
        for port in &c.ports {
            let target = port_target(cid, port.index);
            if !port_indices.insert(port.index) {
                diags.push(
                    Diagnostic::error(
                        "S0810",
                        format!(
                            "controller {:?} has more than one port {}; the later one is not output",
                            c.name, port.index
                        ),
                    )
                    .with_target(target),
                );
                continue;
            }
            if port.kind == PortKind::Dmx {
                diags.push(
                    Diagnostic::warning(
                        "S0112",
                        format!(
                            "controller {:?} port {}: DMX ports are not supported yet; the port is not output",
                            c.name, port.index
                        ),
                    )
                    .with_target(target),
                );
                continue;
            }
            let mut segs: Vec<PatchSegment> = Vec::new();
            let mut marks: Vec<PatchRun> = Vec::new();
            // Wire offset at the start of every run (index = run), then the end of the runs.
            let mut run_starts: Vec<u32> = Vec::with_capacity(port.runs.len() + 1);
            push_segment(
                &mut segs,
                PatchSegment::Dark {
                    nodes: u32::from(port.null_pixels_start),
                },
            );
            for (ri, run) in port.runs.iter().enumerate() {
                let run_target = format!("{target}/runs/{ri}");
                let before = segs_nodes(&segs);
                run_starts.push(before);
                if let PortRun::String { start, .. } = run {
                    marks.push(PatchRun {
                        run: u32::try_from(ri).unwrap_or(u32::MAX),
                        node: before,
                        nodes: 0,
                        start: *start,
                    });
                }
                match run {
                    PortRun::Gap { nodes } => {
                        push_segment(&mut segs, PatchSegment::Dark { nodes: *nodes });
                    }
                    PortRun::String {
                        emitter,
                        string,
                        nodes,
                        mirror,
                        ..
                    } => {
                        let EmitterId::Prop(pid) = emitter else {
                            diags.push(
                                Diagnostic::warning(
                                    "S0112",
                                    "fixtures are not supported yet; the run is skipped",
                                )
                                .with_target(run_target),
                            );
                            continue;
                        };
                        // Wire span of the string: from the table for enabled props, from
                        // regenerated geometry for disabled ones.
                        let live = table.emitter_index(emitter);
                        let strings = match live {
                            Some(i) => table.wire.get(i as usize).map(|w| w.strings.clone()),
                            None => disabled_strings
                                .entry(*emitter)
                                .or_insert_with(|| {
                                    stage
                                        .props
                                        .get(pid)
                                        .and_then(|p| prop_geometry(p).ok())
                                        .map(|g| g.strings)
                                })
                                .clone(),
                        };
                        let span = strings
                            .as_ref()
                            .and_then(|s| s.get(usize::from(*string)).copied());
                        // String-local sub-range, clamped to the string.
                        let sub = |s: StringSpan| -> (u32, u32) {
                            let (a, b) = nodes
                                .as_ref()
                                .map_or((0, s.len), |r| (r.start.min(s.len), r.end.min(s.len)));
                            (s.first_node + a, s.first_node + b.max(a))
                        };
                        let prop = stage.props.get(pid);
                        let Some(span) = span else {
                            let why = match prop {
                                None => "does not exist".to_owned(),
                                Some(p) => format!("{:?} has no string {string}", p.name),
                            };
                            let placeholder =
                                nodes.as_ref().map_or(0, |r| r.end.saturating_sub(r.start));
                            diags.push(
                                Diagnostic::warning(
                                    "S0804",
                                    format!(
                                        "patched prop {pid} {why}; {placeholder} dark node(s) keep the chain aligned"
                                    ),
                                )
                                .with_target(run_target),
                            );
                            push_segment(&mut segs, PatchSegment::Dark { nodes: placeholder });
                            continue;
                        };
                        let (from, to) = sub(span);
                        if nodes
                            .as_ref()
                            .is_some_and(|r| r.end > span.len || r.start > r.end)
                        {
                            diags.push(
                                Diagnostic::warning(
                                    "S0804",
                                    format!(
                                        "node range {:?} exceeds string {string} ({} nodes); clamped",
                                        nodes, span.len
                                    ),
                                )
                                .with_target(run_target.clone()),
                            );
                        }
                        if !*mirror && !seen.insert((*emitter, *string)) {
                            diags.push(
                                Diagnostic::error(
                                    "S0801",
                                    format!(
                                        "string {string} of prop {:?} is patched more than once; this run stays dark (use mirror for deliberate copies)",
                                        prop.map_or("?", |p| p.name.as_str())
                                    ),
                                )
                                .with_target(run_target),
                            );
                            push_segment(&mut segs, PatchSegment::Dark { nodes: to - from });
                            continue;
                        }
                        match live {
                            Some(i) => {
                                if let Some(wl) = table.wire.get(i as usize) {
                                    wire_segments(&mut segs, wl, i, from, to);
                                    output.insert((*emitter, *string));
                                }
                            }
                            None => {
                                diags.push(
                                    Diagnostic::warning(
                                        "S0804",
                                        format!(
                                            "patched prop {:?} is disabled or has no pixels; {} dark node(s) keep the chain aligned",
                                            prop.map_or("?", |p| p.name.as_str()),
                                            to - from
                                        ),
                                    )
                                    .with_target(run_target),
                                );
                                push_segment(&mut segs, PatchSegment::Dark { nodes: to - from });
                            }
                        }
                    }
                }
            }
            run_starts.push(segs_nodes(&segs));
            for m in &mut marks {
                let i = m.run as usize;
                if let (Some(a), Some(b)) = (run_starts.get(i), run_starts.get(i + 1)) {
                    m.nodes = b.saturating_sub(*a);
                }
            }
            push_segment(
                &mut segs,
                PatchSegment::Dark {
                    nodes: u32::from(port.null_pixels_end),
                },
            );
            if port.reverse {
                segs = reverse_segments(&segs);
                let total = segs_nodes(&segs);
                for m in &mut marks {
                    m.node = total.saturating_sub(m.node.saturating_add(m.nodes));
                }
                marks.reverse();
            }
            let mut wire_nodes: u32 = segs.iter().map(PatchSegment::nodes).sum();
            if let Some(max) = port.max_pixels {
                let factor = group_factor(&port.grouping);
                let limit = max / factor;
                if wire_nodes > limit {
                    diags.push(
                        Diagnostic::error(
                            "S0803",
                            format!(
                                "controller {:?} port {}: {} nodes exceed the port limit of {max}; truncated",
                                c.name,
                                port.index,
                                u64::from(wire_nodes) * u64::from(factor)
                            ),
                        )
                        .with_target(target),
                    );
                    truncate_segments(&mut segs, limit);
                    wire_nodes = limit;
                    marks.retain(|m| m.node < limit);
                    for m in &mut marks {
                        m.nodes = m.nodes.min(limit.saturating_sub(m.node));
                    }
                }
            }
            ports.push(PatchPort {
                index: port.index,
                kind: port.kind,
                addressing: port.addressing,
                segments: segs.into(),
                wire_nodes,
                runs: marks.into(),
                params: PortParams {
                    ic: port.ic.clone(),
                    color_order: port.color_order.clone(),
                    grouping: port.grouping.clone(),
                    output: port.output.clone(),
                },
            });
        }
        let version = hash_patch_controller(cid, &ports);
        let fresh = PatchController {
            id: cid,
            version,
            ports: ports.into(),
        };
        let reused = prev
            .and_then(|p| p.controller(cid))
            .filter(|old| old.version == version && ***old == fresh)
            .cloned();
        controllers.push(reused.unwrap_or_else(|| Arc::new(fresh)));
    }

    // S0802: strings of enabled props that no controller outputs.
    for (i, id) in table.emitter_ids.iter().enumerate() {
        let Some(wl) = table.wire.get(i) else {
            continue;
        };
        let unpatched = (0..wl.strings.len())
            .filter(|&s| u16::try_from(s).is_ok_and(|s| !output.contains(&(*id, s))))
            .count();
        if unpatched > 0 {
            let (name, target) = match id {
                EmitterId::Prop(pid) => (
                    stage.props.get(pid).map_or("?", |p| p.name.as_str()),
                    format!("/stage/props/{pid}"),
                ),
                EmitterId::Fixture(fid) => ("fixture", format!("/stage/fixtures/{fid}")),
            };
            diags.push(
                Diagnostic::info(
                    "S0802",
                    format!(
                        "{unpatched} of {} string(s) of {name:?} are not patched and are not output",
                        wl.strings.len()
                    ),
                )
                .with_target(target),
            );
        }
    }

    (
        PatchTable {
            controllers: controllers.into(),
        },
        diags,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ops::Range;

    use lux_model::doc::stage::{NodeRangeSet, Port, Prop, Stage};
    use proptest::prelude::*;

    use super::*;
    use crate::geometry::prop_geometry;
    use crate::pixel_table::compile_pixel_table;
    use crate::test_util::{controller, line, pid, port, run, stage, with_controllers};

    fn table(s: &Stage) -> PixelTable {
        let geometry = s
            .props
            .values()
            .filter_map(|p| Some((EmitterId::Prop(p.id), Arc::new(prop_geometry(p).ok()?))))
            .collect();
        compile_pixel_table(s, &geometry).0
    }

    fn patch(s: &Stage) -> (PixelTable, PatchTable, Vec<Diagnostic>) {
        let t = table(s);
        let (p, d) = compile_patch(s, &t, None);
        (t, p, d)
    }

    /// The port's wire stream: one entry per wire node, `None` for dark nodes.
    fn expand(p: &PatchPort) -> Vec<Option<u32>> {
        let mut out = Vec::new();
        for s in &*p.segments {
            match s {
                PatchSegment::Pixels { len, .. } => out.extend((0..*len).map(|k| s.pixel_at(k))),
                PatchSegment::Dark { nodes } => out.extend((0..*nodes).map(|_| None)),
            }
        }
        out
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code.as_ref()).collect()
    }

    fn some(r: Range<u32>) -> Vec<Option<u32>> {
        r.map(Some).collect()
    }

    fn dark(n: usize) -> Vec<Option<u32>> {
        vec![None; n]
    }

    fn cat(parts: Vec<Vec<Option<u32>>>) -> Vec<Option<u32>> {
        parts.concat()
    }

    fn one_port(props: Vec<Prop>, p: Port) -> Stage {
        with_controllers(stage(props), vec![controller(1, vec![p])])
    }

    #[test]
    fn daisy_chain_with_nulls_and_gap() {
        let mut p = port(0, vec![run(1, 0), PortRun::Gap { nodes: 3 }, run(2, 0)]);
        p.null_pixels_start = 2;
        p.null_pixels_end = 1;
        let s = one_port(vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])], p);
        let (_, pt, d) = patch(&s);
        assert!(d.is_empty(), "{d:?}");
        let pp = &pt.controllers[0].ports[0];
        assert_eq!(
            &*pp.segments,
            &[
                PatchSegment::Dark { nodes: 2 },
                PatchSegment::Pixels {
                    first: 0,
                    len: 10,
                    step: 1,
                    emitter: 0
                },
                PatchSegment::Dark { nodes: 3 },
                PatchSegment::Pixels {
                    first: 10,
                    len: 5,
                    step: 1,
                    emitter: 1
                },
                PatchSegment::Dark { nodes: 1 },
            ]
        );
        assert_eq!(pp.wire_nodes, 21);
        assert_eq!(pp.params.ic.as_deref(), Some("ws2811"));
    }

    #[test]
    fn run_marks_follow_wire_order_reverse_and_pins() {
        let mut p = port(0, vec![run(1, 0), PortRun::Gap { nodes: 3 }, run(2, 0)]);
        p.null_pixels_start = 2;
        p.null_pixels_end = 1;
        if let Some(PortRun::String { start, .. }) = p.runs.get_mut(2) {
            *start = StartAddress::Pin {
                universe: 7,
                channel: 1,
            };
        }
        let s = one_port(
            vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])],
            p.clone(),
        );
        let (_, pt, _) = patch(&s);
        let pin = StartAddress::Pin {
            universe: 7,
            channel: 1,
        };
        assert_eq!(
            &*pt.controllers[0].ports[0].runs,
            &[
                PatchRun {
                    run: 0,
                    node: 2,
                    nodes: 10,
                    start: StartAddress::Auto
                },
                PatchRun {
                    run: 2,
                    node: 15,
                    nodes: 5,
                    start: pin
                },
            ]
        );
        let v0 = pt.controllers[0].version;
        // Reversed: 21 wire nodes; run 2 now starts after the end null.
        p.reverse = true;
        let s = one_port(
            vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])],
            p.clone(),
        );
        let (_, pt, _) = patch(&s);
        let runs = &pt.controllers[0].ports[0].runs;
        assert_eq!((runs[0].run, runs[0].node, runs[0].nodes), (2, 1, 5));
        assert_eq!((runs[1].run, runs[1].node, runs[1].nodes), (0, 9, 10));
        // Changing only the pin changes the version (04 recompiles the device).
        p.reverse = false;
        if let Some(PortRun::String { start, .. }) = p.runs.get_mut(2) {
            *start = StartAddress::Auto;
        }
        let s = one_port(vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])], p);
        let (_, pt, _) = patch(&s);
        assert_ne!(pt.controllers[0].version, v0);
    }

    #[test]
    fn reversed_port() {
        let mut p = port(0, vec![run(1, 0), PortRun::Gap { nodes: 3 }, run(2, 0)]);
        p.reverse = true;
        p.null_pixels_start = 1;
        let s = one_port(vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])], p);
        let (_, pt, _) = patch(&s);
        let pp = &pt.controllers[0].ports[0];
        assert_eq!(
            &*pp.segments,
            &[
                PatchSegment::Pixels {
                    first: 14,
                    len: 5,
                    step: -1,
                    emitter: 1
                },
                PatchSegment::Dark { nodes: 3 },
                PatchSegment::Pixels {
                    first: 9,
                    len: 10,
                    step: -1,
                    emitter: 0
                },
                PatchSegment::Dark { nodes: 1 },
            ]
        );
        let mut want = cat(vec![dark(1), some(0..10), dark(3), some(10..15)]);
        want.reverse();
        assert_eq!(expand(pp), want);
    }

    #[test]
    fn strings_sub_ranges_and_prop_reverse() {
        // Two strings of 5; the prop is reversed, so wire string 0 is the visual end.
        let mut a = line(1, "a", 10, 2, &[]);
        a.reverse = true;
        let mut sub = run(1, 1);
        if let PortRun::String { nodes, .. } = &mut sub {
            *nodes = Some(1..3);
        }
        let s = one_port(vec![a], port(0, vec![run(1, 0), sub]));
        let (t, pt, d) = patch(&s);
        let wl = &t.wire[0];
        let wire: Vec<Option<u32>> = (0..wl.node_count).map(|w| wl.pixel_of(w)).collect();
        let pp = &pt.controllers[0].ports[0];
        let want = cat(vec![wire[0..5].to_vec(), wire[6..8].to_vec()]);
        assert_eq!(expand(pp), want);
        // String 1 is only partly output, but it is output: no S0802.
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn out_of_range_sub_range_is_clamped() {
        let mut r = run(1, 0);
        if let PortRun::String { nodes, .. } = &mut r {
            *nodes = Some(8..20);
        }
        let s = one_port(vec![line(1, "a", 10, 1, &[])], port(0, vec![r]));
        let (_, pt, d) = patch(&s);
        assert_eq!(expand(&pt.controllers[0].ports[0]), some(8..10));
        assert!(codes(&d).contains(&"S0804"), "{d:?}");
    }

    #[test]
    fn hidden_nodes_stay_dark() {
        let mut a = line(1, "a", 6, 1, &[]);
        a.hidden_nodes = NodeRangeSet(std::iter::once(2..4).collect());
        let s = one_port(vec![a], port(0, vec![run(1, 0)]));
        let (_, pt, _) = patch(&s);
        let pp = &pt.controllers[0].ports[0];
        assert_eq!(pp.wire_nodes, 6);
        assert_eq!(expand(pp), cat(vec![some(0..2), dark(2), some(2..4)]));
    }

    #[test]
    fn disabled_middle_prop_keeps_the_chain_aligned() {
        let mut b = line(2, "b", 7, 1, &[]);
        b.enabled = false;
        let s = one_port(
            vec![line(1, "a", 4, 1, &[]), b, line(3, "c", 5, 1, &[])],
            port(0, vec![run(1, 0), run(2, 0), run(3, 0)]),
        );
        let (t, pt, d) = patch(&s);
        assert_eq!(t.len, 9);
        let pp = &pt.controllers[0].ports[0];
        assert_eq!(expand(pp), cat(vec![some(0..4), dark(7), some(4..9)]));
        assert_eq!(codes(&d), ["S0804"]);
        // A missing prop / string cannot know its length: zero nodes, still S0804.
        let s = one_port(
            vec![line(1, "a", 4, 1, &[])],
            port(0, vec![run(1, 0), run(1, 3), run(9, 0)]),
        );
        let (_, pt, d) = patch(&s);
        assert_eq!(expand(&pt.controllers[0].ports[0]), some(0..4));
        assert_eq!(codes(&d), ["S0804", "S0804"]);
    }

    #[test]
    fn over_capacity_port_is_truncated() {
        let mut p = port(0, vec![run(1, 0), PortRun::Gap { nodes: 2 }, run(2, 0)]);
        p.max_pixels = Some(13);
        let s = one_port(vec![line(1, "a", 10, 1, &[]), line(2, "b", 5, 1, &[])], p);
        let (_, pt, d) = patch(&s);
        let pp = &pt.controllers[0].ports[0];
        assert_eq!(pp.wire_nodes, 13);
        assert_eq!(expand(pp), cat(vec![some(0..10), dark(2), some(10..11)]));
        assert_eq!(codes(&d), ["S0803"]);
        // Grouping divides the limit.
        let mut p = port(0, vec![run(1, 0)]);
        p.max_pixels = Some(12);
        p.grouping = Grouping::ControllerGroups(3);
        let s = one_port(vec![line(1, "a", 10, 1, &[])], p);
        let (_, pt, d) = patch(&s);
        assert_eq!(pt.controllers[0].ports[0].wire_nodes, 4);
        assert_eq!(codes(&d), ["S0803"]);
    }

    #[test]
    fn double_patch_and_mirror() {
        let s = with_controllers(
            stage(vec![line(1, "a", 3, 1, &[])]),
            vec![
                controller(1, vec![port(0, vec![run(1, 0)])]),
                controller(2, vec![port(0, vec![run(1, 0)])]),
            ],
        );
        let (_, pt, d) = patch(&s);
        assert_eq!(codes(&d), ["S0801"]);
        assert_eq!(expand(&pt.controllers[0].ports[0]), some(0..3));
        assert_eq!(expand(&pt.controllers[1].ports[0]), dark(3));

        let mut m = run(1, 0);
        if let PortRun::String { mirror, .. } = &mut m {
            *mirror = true;
        }
        let s = one_port(vec![line(1, "a", 3, 1, &[])], port(0, vec![run(1, 0), m]));
        let (_, pt, d) = patch(&s);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            expand(&pt.controllers[0].ports[0]),
            cat(vec![some(0..3), some(0..3)])
        );
    }

    #[test]
    fn unpatched_strings_duplicate_ports_and_dmx() {
        let mut dmx = port(1, vec![]);
        dmx.kind = PortKind::Dmx;
        let s = with_controllers(
            stage(vec![line(1, "a", 4, 2, &[]), line(2, "b", 3, 1, &[])]),
            vec![controller(
                1,
                vec![port(0, vec![run(1, 0)]), port(0, vec![run(1, 1)]), dmx],
            )],
        );
        let (_, pt, d) = patch(&s);
        assert_eq!(pt.controllers[0].ports.len(), 1);
        let mut c = codes(&d);
        c.sort_unstable();
        assert_eq!(c, ["S0112", "S0802", "S0802", "S0810"]);
    }

    #[test]
    fn disabled_controllers_and_order() {
        let mut c2 = controller(2, vec![port(0, vec![run(1, 0)])]);
        c2.enabled = false;
        let mut s = with_controllers(
            stage(vec![line(1, "a", 3, 1, &[])]),
            vec![controller(1, vec![]), c2, controller(3, vec![])],
        );
        s.controller_order.clear();
        s.controller_order.push_back(crate::test_util::cid(3));
        let (_, pt, d) = patch(&s);
        let ids: Vec<_> = pt.controllers.iter().map(|c| c.id).collect();
        assert_eq!(ids, [crate::test_util::cid(3), crate::test_util::cid(1)]);
        assert_eq!(codes(&d), ["S0802"]);
    }

    #[test]
    fn unchanged_controllers_reuse_their_arc() {
        let s = with_controllers(
            stage(vec![line(1, "a", 3, 1, &[]), line(2, "b", 3, 1, &[])]),
            vec![
                controller(1, vec![port(0, vec![run(1, 0)])]),
                controller(2, vec![port(0, vec![run(2, 0)])]),
            ],
        );
        let t = table(&s);
        let (p1, _) = compile_patch(&s, &t, None);
        let (p2, _) = compile_patch(&s, &t, Some(&p1));
        assert!(Arc::ptr_eq(&p1.controllers[0], &p2.controllers[0]));
        assert!(Arc::ptr_eq(&p1.controllers[1], &p2.controllers[1]));

        let mut s2 = s.clone();
        let cid2 = crate::test_util::cid(2);
        let mut c = s2.controllers.get(&cid2).unwrap().clone();
        c.ports[0].null_pixels_start = 1;
        s2.controllers.insert(cid2, c);
        let (p3, _) = compile_patch(&s2, &t, Some(&p2));
        assert!(Arc::ptr_eq(&p2.controllers[0], &p3.controllers[0]));
        assert!(!Arc::ptr_eq(&p2.controllers[1], &p3.controllers[1]));
        assert_ne!(p2.controllers[1].version, p3.controllers[1].version);
    }

    #[test]
    fn segment_helpers() {
        let mut v = Vec::new();
        for f in [5, 4, 3] {
            push_segment(
                &mut v,
                PatchSegment::Pixels {
                    first: f,
                    len: 1,
                    step: 1,
                    emitter: 0,
                },
            );
        }
        assert_eq!(
            v,
            [PatchSegment::Pixels {
                first: 5,
                len: 3,
                step: -1,
                emitter: 0
            }]
        );
        push_segment(&mut v, PatchSegment::Dark { nodes: 0 });
        assert_eq!(v.len(), 1);
        let mut t = vec![PatchSegment::Dark { nodes: 2 }, v[0]];
        truncate_segments(&mut t, 2);
        assert_eq!(t, [PatchSegment::Dark { nodes: 2 }]);
    }

    /// Generated run description: (prop, string, optional sub-range, mirror) or a gap.
    #[derive(Clone, Debug)]
    enum GenRun {
        String(u8, u8, Option<(u8, u8)>, bool),
        Gap(u8),
    }

    fn arb_prop() -> impl Strategy<Value = (u8, u8, bool, bool, Option<(u8, u8)>)> {
        // (nodes per string, strings, reverse, enabled, hidden range)
        (
            1u8..8,
            1u8..4,
            any::<bool>(),
            prop::bool::weighted(0.85),
            prop::option::of((0u8..20, 0u8..6)),
        )
    }

    fn arb_run() -> impl Strategy<Value = GenRun> {
        prop_oneof![
            4 => (0u8..4, 0u8..4, prop::option::of((0u8..10, 0u8..10)), prop::bool::weighted(0.2))
                .prop_map(|(p, s, n, m)| GenRun::String(p, s, n, m)),
            1 => (0u8..4).prop_map(GenRun::Gap),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        /// The patch equals an independent per-node oracle built from the wire layouts;
        /// `wire_nodes` is the segment total; every pixel segment stays in its emitter; no
        /// pixel is output twice by non-mirror runs.
        #[test]
        fn patch_matches_oracle(
            props in prop::collection::vec(arb_prop(), 1..4),
            ports in prop::collection::vec(
                (prop::collection::vec(arb_run(), 0..6), 0u8..3, 0u8..3, any::<bool>(),
                 prop::option::of(0u32..40)),
                1..3,
            ),
        ) {
            let built: Vec<Prop> = props
                .iter()
                .enumerate()
                .map(|(i, &(nps, strings, reverse, enabled, hidden))| {
                    let n = u32::from(nps) * u32::from(strings);
                    let mut p = line(i as u128 + 1, &format!("p{i}"), n, u32::from(strings), &[]);
                    p.reverse = reverse;
                    p.enabled = enabled;
                    if let Some((a, len)) = hidden {
                        let a = u32::from(a);
                        p.hidden_nodes = NodeRangeSet(std::iter::once(a..a + u32::from(len)).collect());
                    }
                    p
                })
                .collect();
            let doc_ports: Vec<Port> = ports
                .iter()
                .enumerate()
                .map(|(i, (runs, ns, ne, rev, max))| {
                    let runs = runs
                        .iter()
                        .map(|r| match *r {
                            GenRun::Gap(n) => PortRun::Gap { nodes: u32::from(n) },
                            GenRun::String(p, st, sub, mirror) => PortRun::String {
                                emitter: EmitterId::Prop(pid(u128::from(p) + 1)),
                                string: u16::from(st),
                                nodes: sub.map(|(a, b)| u32::from(a)..u32::from(a.max(b))),
                                mirror,
                                start: Default::default(),
                            },
                        })
                        .collect();
                    let mut p = port(i as u16, runs);
                    p.null_pixels_start = u16::from(*ns);
                    p.null_pixels_end = u16::from(*ne);
                    p.reverse = *rev;
                    p.max_pixels = *max;
                    p
                })
                .collect();
            let s = with_controllers(stage(built), vec![controller(1, doc_ports.clone())]);
            let (t, pt, _) = patch(&s);

            // Oracle.
            let mut seen = HashSet::new();
            let geo: HashMap<EmitterId, _> = s
                .props
                .values()
                .map(|p| (EmitterId::Prop(p.id), prop_geometry(p).unwrap()))
                .collect();
            let mut out_pixels = HashSet::new();
            prop_assert_eq!(pt.controllers[0].ports.len(), doc_ports.len());
            for (dp, pp) in doc_ports.iter().zip(pt.controllers[0].ports.iter()) {
                let mut want = dark(usize::from(dp.null_pixels_start));
                for r in &dp.runs {
                    match r {
                        PortRun::Gap { nodes } => want.extend(dark(*nodes as usize)),
                        PortRun::String { emitter, string, nodes, mirror, .. } => {
                            let Some(g) = geo.get(emitter) else {
                                want.extend(dark(nodes.as_ref().map_or(0, ExactSizeIterator::len)));
                                continue;
                            };
                            let Some(span) = g.strings.get(usize::from(*string)) else {
                                want.extend(dark(nodes.as_ref().map_or(0, ExactSizeIterator::len)));
                                continue;
                            };
                            let (a, b) = nodes.as_ref().map_or((0, span.len), |r| {
                                (r.start.min(span.len), r.end.min(span.len))
                            });
                            let wires = span.first_node + a..span.first_node + b.max(a);
                            let first_time = *mirror || seen.insert((*emitter, *string));
                            match t.emitter_index(emitter) {
                                Some(i) if first_time => {
                                    let wl = &t.wire[i as usize];
                                    want.extend(wires.map(|w| wl.pixel_of(w)));
                                }
                                _ => want.extend(dark(wires.len())),
                            }
                        }
                    }
                }
                want.extend(dark(usize::from(dp.null_pixels_end)));
                if dp.reverse {
                    want.reverse();
                }
                if let Some(max) = dp.max_pixels {
                    want.truncate(max as usize);
                }
                prop_assert_eq!(expand(pp), want.clone());
                prop_assert_eq!(pp.wire_nodes as usize, want.len());
                for seg in &pp.segments {
                    if let PatchSegment::Pixels { emitter, len, .. } = *seg {
                        prop_assert!(len > 0);
                        let er = &t.emitters[emitter as usize];
                        for k in 0..len {
                            let px = seg.pixel_at(k).unwrap();
                            prop_assert!(px >= er.first && px < er.end());
                        }
                    }
                }
                let mirrored = dp.runs.iter().any(|r| matches!(r, PortRun::String { mirror: true, .. }));
                if !mirrored {
                    for px in want.iter().flatten() {
                        prop_assert!(out_pixels.insert(*px), "pixel {} output twice", px);
                    }
                }
            }
        }
    }
}
