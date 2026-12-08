//! Patch guardrails S0806–S0809 with one-click fixes (09 C.5, M1 item 09-8).
//!
//! | code | severity | condition | fixes |
//! |---|---|---|---|
//! | S0806 | error | two runs (same or different controllers sending to the same receiver) write the same universe/channel | "Set all to Auto" (same controller only: every pinned run involved → `Auto`, every absolute port involved → `Sequential`), "Move later run to next free universe" (pin the later run after the last universe used on that receiver) |
//! | S0807 | warn | a `Pin` leaves a gap of more than 8 unused universes after the previous run | "Set to Auto" |
//! | S0808 | error | `split_pixels` on a controller whose model cannot reassemble split pixels | "Turn off split" |
//! | S0809 | warn | a run pushes its port past 90 % of the port limit (`Port.max_pixels`, else the model's `max_pixels_per_port`) | "Move to next free port" |
//!
//! Inputs are the stage document and the plan compiled from it: the plan's
//! [`RunPlan`](crate::plan::RunPlan)s carry every run's resolved channels and its overlap
//! status. "Later" means later in resolution order (controller patch order, port order, wire
//! order). Inside one controller the later overlapping run is not output (09 C.5, decided by
//! the plan compiler); across controllers both keep sending (each device is compiled on its
//! own) and S0806 tells the user to fix it.
//!
//! Fixes are data ([`FixEdit`]) so `lux-output` stays independent of `lux-commands`; the
//! engine (`lux-engine` patch service) converts each edit to a `Command`
//! (`StageCommand::SetStartAddress`, `Set` on a document path, `StageCommand::MoveRun`) and
//! submits them as one undoable batch. Document paths address ports by their position in
//! `Controller.ports`; diagnostic targets use the physical port number like 03's S08xx codes.
//!
//! **Owner:** patch agent (M1e).

use std::net::IpAddr;

use lux_core::Diagnostic;
use lux_core::id::ControllerId;
use lux_model::doc::output::ProtocolSettings;
use lux_model::doc::patch::StartAddress;
use lux_model::doc::stage::{Controller, PortAddressing, PortKind, PortRun, Stage};
use serde::{Deserialize, Serialize};

use crate::controller_db;
use crate::encode::EncoderKind;
use crate::plan::{
    ChannelInterval, DevicePlan, OutputPlan, RunPlace, RunPlan, RunStatus, one_based,
};

/// Address overlap.
pub const S0806: &str = "S0806";
/// Large universe gap after a pin.
pub const S0807: &str = "S0807";
/// Split pixels unsupported by the controller model.
pub const S0808: &str = "S0808";
/// Port near its pixel limit.
pub const S0809: &str = "S0809";

/// Unused universes a pin may leave before S0807 (09 C.5: "larger than 8").
pub const MAX_PIN_GAP: u32 = 8;

/// Fraction of the port limit at which S0809 warns (09 C.5: 90 %), as `num / den`.
pub const PORT_WARN_NUM: u32 = 9;
/// Denominator of [`PORT_WARN_NUM`].
pub const PORT_WARN_DEN: u32 = 10;

/// Fix label of S0806 (all runs involved to Auto).
pub const FIX_ALL_AUTO: &str = "Set all to Auto";
/// Fix label of S0806 (move the later run).
pub const FIX_NEXT_UNIVERSE: &str = "Move later run to next free universe";
/// Fix label of S0807.
pub const FIX_AUTO: &str = "Set to Auto";
/// Fix label of S0808.
pub const FIX_SPLIT_OFF: &str = "Turn off split";
/// Fix label of S0809.
pub const FIX_NEXT_PORT: &str = "Move to next free port";

/// A port run reference (controller, physical port, run index).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RunAt {
    /// Controller.
    pub controller: ControllerId,
    /// Physical port.
    pub port: u16,
    /// Run index.
    pub index: u32,
}

/// One document edit of a fix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FixEdit {
    /// Set a run's start address.
    SetStart {
        /// Run.
        run: RunAt,
        /// New start.
        start: StartAddress,
    },
    /// Set a JSON value at a document path.
    Set {
        /// Document path.
        path: String,
        /// Value.
        value: serde_json::Value,
    },
    /// Move a run.
    MoveRun {
        /// From.
        from: RunAt,
        /// To (`index` = the target port's run count appends).
        to: RunAt,
    },
}

/// A one-click fix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchFix {
    /// Button label (spec wording).
    pub label: String,
    /// Edits applied as one undoable batch.
    pub edits: Vec<FixEdit>,
}

/// A raised guardrail.
#[derive(Clone, Debug, PartialEq)]
pub struct Guardrail {
    /// Diagnostic (code, severity, message, target path).
    pub diagnostic: Diagnostic,
    /// Fixes, in button order.
    pub fixes: Vec<PatchFix>,
}

/// Evaluates all guardrails for the compiled `plan` of `stage`. Deterministic (plan order).
#[must_use]
pub fn check(stage: &Stage, plan: &OutputPlan) -> Vec<Guardrail> {
    let mut out = Vec::new();
    overlaps(stage, plan, &mut out);
    for dev in plan.devices.iter() {
        pin_gaps(dev, &mut out);
        port_limits(stage, dev, &mut out);
    }
    split_support(stage, &mut out);
    out
}

fn run_target(c: ControllerId, port: u16, run: u32) -> String {
    format!("/stage/controllers/{c}/ports/{port}/runs/{run}")
}

fn controller_name(stage: &Stage, c: ControllerId) -> &str {
    stage.controllers.get(&c).map_or("?", |c| c.name.as_str())
}

/// Position of physical port `index` in `Controller.ports` (document paths).
fn port_pos(stage: &Stage, c: ControllerId, index: u16) -> Option<usize> {
    stage
        .controllers
        .get(&c)?
        .ports
        .iter()
        .position(|p| p.index == index)
}

/// Universes of one receiver share a numbering: same protocol and same destination host
/// (sACN multicast: every multicast sender of the network).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Receiver {
    Unicast(&'static str, IpAddr),
    SacnMulticast,
}

fn receiver(d: &DevicePlan) -> Option<Receiver> {
    match &d.protocol {
        EncoderKind::Ddp(_) => None,
        EncoderKind::Sacn(_) if !d.packet_dests.is_empty() => Some(Receiver::SacnMulticast),
        p => Some(Receiver::Unicast(p.name(), d.dest.ip())),
    }
}

fn intervals(r: &RunPlan) -> &[ChannelInterval] {
    match &r.place {
        RunPlace::Universes(iv) => iv,
        RunPlace::Bytes(_) => &[],
    }
}

fn first_hit(a: &RunPlan, b: &RunPlan) -> Option<ChannelInterval> {
    intervals(a)
        .iter()
        .find(|x| intervals(b).iter().any(|y| x.overlaps(y)))
        .copied()
}

/// S0806.
fn overlaps(stage: &Stage, plan: &OutputPlan, out: &mut Vec<Guardrail>) {
    let devices = &plan.devices;
    for (di, dev) in devices.iter().enumerate() {
        let Some(rx) = receiver(dev) else {
            continue;
        };
        for later in &dev.runs {
            // Earlier run, same controller (decided by the plan compiler) …
            let earlier = match later.status {
                RunStatus::Overlaps { port, run } => dev
                    .runs
                    .iter()
                    .find(|r| r.port == port && r.run == run)
                    .map(|r| (dev.id, r)),
                RunStatus::Output => None,
            };
            // … or an output run of an earlier device on the same receiver.
            let earlier = earlier.or_else(|| {
                if later.status != RunStatus::Output {
                    return None;
                }
                devices[..di]
                    .iter()
                    .filter(|d| receiver(d).as_ref() == Some(&rx))
                    .find_map(|d| {
                        d.runs
                            .iter()
                            .filter(|r| r.status == RunStatus::Output)
                            .find(|r| first_hit(later, r).is_some())
                            .map(|r| (d.id, r))
                    })
            });
            let Some((ec, er)) = earlier else {
                continue;
            };
            let at = first_hit(later, er).or_else(|| intervals(later).first().copied());
            let same = ec == dev.id;
            let where_ = at.map_or_else(String::new, |iv| {
                format!(" in universe {} channel {}", iv.universe, iv.start + 1)
            });
            let message = format!(
                "controller {:?} port {} run {} overlaps controller {:?} port {} run {}{where_}; {}",
                dev.name,
                one_based(later.port),
                one_based(later.run),
                controller_name(stage, ec),
                one_based(er.port),
                one_based(er.run),
                if same {
                    "the later run is not output"
                } else {
                    "both are sent to the same receiver"
                }
            );
            let mut fixes = Vec::new();
            if same {
                let mut edits = Vec::new();
                for (c, r) in [(ec, er), (dev.id, later)] {
                    if matches!(r.start, StartAddress::Pin { .. }) {
                        let e = FixEdit::SetStart {
                            run: RunAt {
                                controller: c,
                                port: r.port,
                                index: r.run,
                            },
                            start: StartAddress::Auto,
                        };
                        if !edits.contains(&e) {
                            edits.push(e);
                        }
                    }
                    let absolute = stage
                        .controllers
                        .get(&c)
                        .and_then(|cc| cc.ports.iter().find(|p| p.index == r.port))
                        .is_some_and(|p| matches!(p.addressing, PortAddressing::Absolute { .. }));
                    if absolute && let Some(pos) = port_pos(stage, c, r.port) {
                        let e = FixEdit::Set {
                            path: format!("/stage/controllers/{c}/ports/{pos}/addressing"),
                            value: serde_json::Value::String("Sequential".to_owned()),
                        };
                        if !edits.contains(&e) {
                            edits.push(e);
                        }
                    }
                }
                if !edits.is_empty() {
                    fixes.push(PatchFix {
                        label: FIX_ALL_AUTO.to_owned(),
                        edits,
                    });
                }
            }
            if let Some(u) = next_free_universe(plan, &rx)
                && let Ok(universe) = u16::try_from(u)
                && universe_valid(dev, u)
            {
                fixes.push(PatchFix {
                    label: FIX_NEXT_UNIVERSE.to_owned(),
                    edits: vec![FixEdit::SetStart {
                        run: RunAt {
                            controller: dev.id,
                            port: later.port,
                            index: later.run,
                        },
                        start: StartAddress::Pin {
                            universe,
                            channel: 1,
                        },
                    }],
                });
            }
            out.push(Guardrail {
                diagnostic: Diagnostic::error(S0806, message)
                    .with_target(run_target(dev.id, later.port, later.run))
                    .with_epoch(plan.epoch),
                fixes,
            });
        }
    }
}

/// One past the highest universe any device of receiver `rx` sends.
fn next_free_universe(plan: &OutputPlan, rx: &Receiver) -> Option<u32> {
    plan.devices
        .iter()
        .filter(|d| receiver(d).as_ref() == Some(rx))
        .flat_map(|d| d.packets.iter().map(|p| u32::from(p.universe)))
        .max()
        .and_then(|u| u.checked_add(1))
}

fn universe_valid(dev: &DevicePlan, u: u32) -> bool {
    match &dev.protocol {
        EncoderKind::ArtNet(_) => u <= u32::from(crate::encode::artnet::PortAddress::MAX),
        EncoderKind::Sacn(_) => (u32::from(crate::encode::sacn::UNIVERSE_MIN)
            ..=u32::from(crate::encode::sacn::UNIVERSE_MAX))
            .contains(&u),
        EncoderKind::Ddp(_) => false,
    }
}

/// S0807.
fn pin_gaps(dev: &DevicePlan, out: &mut Vec<Guardrail>) {
    let mut prev_max: Option<u32> = None;
    for r in &dev.runs {
        if r.status != RunStatus::Output {
            continue;
        }
        if let StartAddress::Pin { universe, channel } = r.start
            && r.place.first_universe() == Some(u32::from(universe))
            && let Some(prev) = prev_max
        {
            let gap = u32::from(universe).saturating_sub(prev.saturating_add(1));
            if gap > MAX_PIN_GAP {
                out.push(Guardrail {
                    diagnostic: Diagnostic::warning(
                        S0807,
                        format!(
                            "controller {:?} port {} run {} is pinned at U{universe}.{channel}, leaving {gap} unused universe(s) after U{prev}",
                            dev.name,
                            one_based(r.port),
                            one_based(r.run)
                        ),
                    )
                    .with_target(run_target(dev.id, r.port, r.run)),
                    fixes: vec![PatchFix {
                        label: FIX_AUTO.to_owned(),
                        edits: vec![FixEdit::SetStart {
                            run: RunAt {
                                controller: dev.id,
                                port: r.port,
                                index: r.run,
                            },
                            start: StartAddress::Auto,
                        }],
                    }],
                });
            }
        }
        if let Some(u) = r.place.last_universe() {
            prev_max = Some(prev_max.map_or(u, |p| p.max(u)));
        }
    }
}

/// Pixel limit of a port: the document's `max_pixels`, else the controller model's.
fn port_limit(c: &Controller, index: u16) -> Option<u32> {
    c.ports
        .iter()
        .find(|p| p.index == index)
        .and_then(|p| p.max_pixels)
        .or_else(|| controller_db::caps_of(c.vendor.as_ref()).max_pixels_per_port)
}

fn warn_at(limit: u32) -> u32 {
    u32::try_from(u64::from(limit) * u64::from(PORT_WARN_NUM) / u64::from(PORT_WARN_DEN))
        .unwrap_or(u32::MAX)
}

/// S0809.
fn port_limits(stage: &Stage, dev: &DevicePlan, out: &mut Vec<Guardrail>) {
    let Some(c) = stage.controllers.get(&dev.id) else {
        return;
    };
    for r in &dev.runs {
        let Some(limit) = port_limit(c, r.port) else {
            continue;
        };
        let warn = warn_at(limit);
        let end = r.node.saturating_add(r.nodes);
        // The run that carries the port across the threshold (later runs follow it).
        if !(r.nodes > 0 && r.node <= warn && end > warn) {
            continue;
        }
        let mut fixes = Vec::new();
        if let Some(to) = free_port(c, dev, r) {
            fixes.push(PatchFix {
                label: FIX_NEXT_PORT.to_owned(),
                edits: vec![FixEdit::MoveRun {
                    from: RunAt {
                        controller: c.id,
                        port: r.port,
                        index: r.run,
                    },
                    to,
                }],
            });
        }
        out.push(Guardrail {
            diagnostic: Diagnostic::warning(
                S0809,
                format!(
                    "controller {:?} port {} run {} reaches node {end} of the port limit {limit} (warning at {}%)",
                    c.name,
                    one_based(r.port),
                    one_based(r.run),
                    PORT_WARN_NUM * 100 / PORT_WARN_DEN
                ),
            )
            .with_target(run_target(c.id, r.port, r.run)),
            fixes,
        });
    }
}

/// The first other pixel port of `c` (document order) that takes `r` and stays at or below
/// the warning threshold.
fn free_port(c: &Controller, dev: &DevicePlan, r: &RunPlan) -> Option<RunAt> {
    c.ports
        .iter()
        .filter(|p| p.index != r.port && p.kind == PortKind::Pixel && p.ic.is_some())
        .find_map(|p| {
            let used = dev
                .ports
                .iter()
                .find(|pp| pp.index == p.index)
                .map_or_else(
                    || {
                        // Not in the plan: only an empty port is a safe target.
                        p.runs
                            .iter()
                            .all(|run| matches!(run, PortRun::Gap { .. }))
                            .then(|| u32::from(p.null_pixels_start) + u32::from(p.null_pixels_end))
                    },
                    |pp| Some(pp.wire_nodes),
                )?;
            let room =
                port_limit(c, p.index).is_none_or(|l| used.saturating_add(r.nodes) <= warn_at(l));
            room.then(|| RunAt {
                controller: c.id,
                port: p.index,
                index: u32::try_from(p.runs.len()).unwrap_or(u32::MAX),
            })
        })
}

/// S0808.
fn split_support(stage: &Stage, out: &mut Vec<Guardrail>) {
    for id in lux_stage::patch::effective_controller_order(stage) {
        let Some(c) = stage.controllers.get(&id) else {
            continue;
        };
        let split = match &c.output.protocol {
            ProtocolSettings::ArtNet(s) => s.layout.split_pixels,
            ProtocolSettings::Sacn(s) => s.layout.split_pixels,
            _ => false,
        };
        if !split {
            continue;
        }
        let Some(entry) = controller_db::entry_of(c.vendor.as_ref()) else {
            continue;
        };
        if entry.caps.split_pixels {
            continue;
        }
        out.push(Guardrail {
            diagnostic: Diagnostic::error(
                S0808,
                format!(
                    "controller {:?} ({} {}) cannot reassemble pixels split across universes, but split_pixels is on",
                    c.name, entry.vendor, entry.model
                ),
            )
            .with_target(format!("/stage/controllers/{id}")),
            fixes: vec![PatchFix {
                label: FIX_SPLIT_OFF.to_owned(),
                edits: vec![FixEdit::Set {
                    path: format!("/stage/controllers/{id}/output/protocol/layout/split_pixels"),
                    value: serde_json::Value::Bool(false),
                }],
            }],
        });
    }
}
