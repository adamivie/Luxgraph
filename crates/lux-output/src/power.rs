//! Power model compile (04 §6): the stage's PSUs, injection zones, port fuses and limits
//! become the plan's [`PowerPlan`]; every segment gets a [`crate::plan::PowerSrc`] (zone,
//! class, port fuse, current model).
//!
//! Diagnostics (04 §4.7):
//!
//! | Code | Severity | Meaning |
//! |---|---|---|
//! | W0430 | warning | pixels with no injection zone while a PSU limits (they are not limited) |
//! | W0431 | warning | a PSU's usable current is below half the estimated full-white current |
//! | E0432 | error | invalid power-model value (non-finite / negative rating, derate, limit, floor, port fuse, attack / release time): that PSU is estimate-only, that limit is ignored, that time is 0 |
//! | E0433 | error | a zone names an unknown PSU (only the zone's own limit applies), or a port an unknown zone (not limited) |
//! | W0434 | warning | more zones / PSUs / port fuses than the limiter holds (the excess is not limited) |
//! | W0435 | warning | an IC's current model exceeds the per-pixel range (the estimate is clamped) |
//! | W0436 | warning | `attack_ms > 0` while something limits: limiting attacks instantly (Invariant P1); the attack applies to estimate-only PSUs only |

use std::collections::HashMap;

use lux_color::power::{
    FuseRt, LIMIT_CLASSES, MAX_FUSES, MAX_POWER_ZONES, MAX_PSUS, NO_INDEX, PolicyRt, PowerPlan,
    PsuRt, ZoneMode, ZoneRt,
};
use lux_core::Diagnostic;
use lux_core::id::ControllerId;
use lux_core::time::Epoch;
use lux_ic::{ChannelLayout, Emitter};
use lux_model::doc::output::{InjectionZoneId, LimitPolicy, PowerModel, PsuId};

use crate::plan::{PowerSrc, Segment};

const A_TO_MA: f32 = 1000.0;

fn finite_nonneg(x: f32) -> bool {
    x.is_finite() && x >= 0.0
}

/// Assembly-side power state of one compile.
#[derive(Debug)]
pub(crate) struct PowerCx {
    epoch: Epoch,
    zones: Vec<ZoneRt>,
    psus: Vec<PsuRt>,
    /// Zone index by id.
    zone_index: HashMap<InjectionZoneId, u32>,
    /// Port fuses in registration order (sorted by key in [`Self::finish`]).
    fuses: Vec<FuseRt>,
    /// Fuse index by key.
    fuse_index: HashMap<(u128, u16), u32>,
    /// Ports referring to an unknown zone (reported once per target).
    unknown: Vec<String>,
    diags: Vec<Diagnostic>,
    model: PowerModel,
}

impl PowerCx {
    /// Validates `model` into zones (sorted by id) and PSUs.
    pub(crate) fn new(model: &PowerModel, epoch: Epoch) -> Self {
        let mut diags = Vec::new();
        let mut err = |code: &'static str, msg: String| {
            diags.push(
                Diagnostic::error(code, msg)
                    .with_target("/stage/power".to_owned())
                    .with_epoch(epoch),
            );
        };
        let policy_of = |p: &LimitPolicy, err: &mut dyn FnMut(&'static str, String)| match p {
            LimitPolicy::Proportional => PolicyRt::Proportional,
            LimitPolicy::Priority { floor } => {
                if floor.is_finite() && (0.0..=1.0).contains(floor) {
                    PolicyRt::Priority { floor: *floor }
                } else {
                    err(
                        "E0432",
                        format!("priority floor {floor} is not in 0..=1; proportional is used"),
                    );
                    PolicyRt::Proportional
                }
            }
        };
        let default_policy = policy_of(&model.policy_default, &mut err);
        let mut psu_index: HashMap<PsuId, u32> = HashMap::new();
        let mut psus: Vec<PsuRt> = Vec::new();
        for (k, p) in model.psus.iter().enumerate() {
            if k >= MAX_PSUS {
                diags.push(
                    Diagnostic::warning(
                        "W0434",
                        format!(
                            "{} PSUs exceed the limiter's {MAX_PSUS}; the excess is not limited",
                            model.psus.len()
                        ),
                    )
                    .with_target("/stage/power".to_owned())
                    .with_epoch(epoch),
                );
                break;
            }
            let usable = p.rated_a * p.derate;
            let valid = finite_nonneg(p.rated_a)
                && p.derate.is_finite()
                && p.derate > 0.0
                && p.derate <= 1.0
                && finite_nonneg(usable);
            let mut err2 = |code: &'static str, msg: String| {
                diags.push(
                    Diagnostic::error(code, msg)
                        .with_target("/stage/power".to_owned())
                        .with_epoch(epoch),
                );
            };
            if !valid && p.enabled {
                err2(
                    "E0432",
                    format!(
                        "PSU {:?}: rated current {} A × derate {} is not a valid limit; the PSU \
                         is estimate-only",
                        p.name, p.rated_a, p.derate
                    ),
                );
            }
            let policy = match &p.policy {
                Some(pol) => policy_of(pol, &mut err2),
                None => default_policy,
            };
            psu_index.insert(p.id, u32::try_from(psus.len()).unwrap_or(NO_INDEX));
            psus.push(PsuRt {
                id: p.id.to_u128(),
                voltage_v: if finite_nonneg(p.voltage_v) {
                    p.voltage_v
                } else {
                    0.0
                },
                limit_ma: if valid {
                    usable * A_TO_MA
                } else {
                    f32::INFINITY
                },
                policy,
                enabled: p.enabled && valid,
                zones: 0..0,
            });
        }
        let mut sorted: Vec<_> = model.zones.iter().collect();
        sorted.sort_by_key(|z| z.id.to_u128());
        sorted.dedup_by_key(|z| z.id);
        let mut zones = Vec::with_capacity(sorted.len().min(MAX_POWER_ZONES));
        let mut zone_index = HashMap::new();
        for (k, z) in sorted.iter().enumerate() {
            if k >= MAX_POWER_ZONES {
                diags.push(
                    Diagnostic::warning(
                        "W0434",
                        format!(
                            "{} injection zones exceed the limiter's {MAX_POWER_ZONES}; the \
                             excess is not limited",
                            sorted.len()
                        ),
                    )
                    .with_target("/stage/power".to_owned())
                    .with_epoch(epoch),
                );
                break;
            }
            let limit_ma = match z.max_a {
                Some(a) if finite_nonneg(a) => a * A_TO_MA,
                Some(a) => {
                    diags.push(
                        Diagnostic::error(
                            "E0432",
                            format!("zone {:?}: max current {a} A is not valid; ignored", z.name),
                        )
                        .with_target("/stage/power".to_owned())
                        .with_epoch(epoch),
                    );
                    f32::INFINITY
                }
                None => f32::INFINITY,
            };
            let (psu, mode, policy) = match psu_index.get(&z.psu) {
                Some(&p) => {
                    let rt = &psus[p as usize];
                    let mode = if rt.enabled {
                        ZoneMode::Full
                    } else {
                        ZoneMode::EstimateOnly
                    };
                    (p, mode, rt.policy)
                }
                None => {
                    diags.push(
                        Diagnostic::error(
                            "E0433",
                            format!(
                                "zone {:?} names PSU {} which does not exist; only the zone's \
                                 own limit applies",
                                z.name, z.psu
                            ),
                        )
                        .with_target("/stage/power".to_owned())
                        .with_epoch(epoch),
                    );
                    (NO_INDEX, ZoneMode::ZoneOnly, default_policy)
                }
            };
            zone_index.insert(z.id, u32::try_from(zones.len()).unwrap_or(NO_INDEX));
            zones.push(ZoneRt {
                id: z.id.to_u128(),
                psu,
                limit_ma,
                quiescent_ma: 0.0,
                policy,
                mode,
                fuses: 0..0,
            });
        }
        Self {
            epoch,
            zones,
            psus,
            zone_index,
            fuses: Vec::new(),
            fuse_index: HashMap::new(),
            unknown: Vec::new(),
            diags,
            model: model.clone(),
        }
    }

    /// Plan zone index of a port's zone (`NO_INDEX` without one; an unknown id is reported).
    pub(crate) fn zone_of(&mut self, id: Option<InjectionZoneId>, target: &str) -> u32 {
        let Some(id) = id else {
            return NO_INDEX;
        };
        if let Some(&z) = self.zone_index.get(&id) {
            return z;
        }
        if !self.unknown.iter().any(|t| t == target) {
            self.unknown.push(target.to_owned());
            self.diags.push(
                Diagnostic::error(
                    "E0433",
                    format!(
                        "a port names injection zone {id}, which does not exist; it is not limited"
                    ),
                )
                .with_target(target.to_owned())
                .with_epoch(self.epoch),
            );
        }
        NO_INDEX
    }

    /// Plan fuse index of a port's fuse (`PortOutput.max_current_a`, 04 §3) in plan zone
    /// `zone` with priority `class` (`NO_INDEX` without a fuse; an invalid value is reported
    /// with E0432 and ignored, fuses past [`MAX_FUSES`] with W0434). The indices are
    /// provisional until [`Self::finish`] sorts the fuses (it remaps the sources).
    pub(crate) fn fuse_of(
        &mut self,
        controller: ControllerId,
        port: u16,
        max_a: Option<f32>,
        (zone, class): (u32, u8),
        target: &str,
    ) -> u32 {
        let Some(a) = max_a else {
            return NO_INDEX;
        };
        let key = (controller.to_u128(), port);
        if let Some(&f) = self.fuse_index.get(&key) {
            return f;
        }
        if !finite_nonneg(a) {
            self.diags.push(
                Diagnostic::error(
                    "E0432",
                    format!("port fuse current {a} A is not valid; the fuse is not enforced"),
                )
                .with_target(target.to_owned())
                .with_epoch(self.epoch),
            );
            self.fuse_index.insert(key, NO_INDEX);
            return NO_INDEX;
        }
        if self.fuses.len() >= MAX_FUSES {
            if self.fuses.len() == MAX_FUSES {
                self.diags.push(
                    Diagnostic::warning(
                        "W0434",
                        format!(
                            "more than {MAX_FUSES} ports have a fuse current; the excess is not \
                             limited"
                        ),
                    )
                    .with_target("/stage/power".to_owned())
                    .with_epoch(self.epoch),
                );
            }
            self.fuse_index.insert(key, NO_INDEX);
            return NO_INDEX;
        }
        let applied = self
            .zones
            .get(zone as usize)
            .is_none_or(|z| z.mode != ZoneMode::EstimateOnly);
        let f = u32::try_from(self.fuses.len()).unwrap_or(NO_INDEX);
        self.fuses.push(FuseRt {
            key,
            zone,
            class: class.min(7),
            limit_ma: a * A_TO_MA,
            quiescent_ma: 0.0,
            applied,
        });
        self.fuse_index.insert(key, f);
        f
    }

    /// The plan's power model: fuses sorted by key (`srcs` remapped), quiescent current per
    /// zone and fuse from their segments, PSU zone and zone fuse lists, and the W0430 / W0431
    /// / W0436 checks.
    pub(crate) fn finish(
        mut self,
        segments: &[Segment],
        srcs: &mut [PowerSrc],
        layouts: &[ChannelLayout],
        diags: &mut Vec<Diagnostic>,
    ) -> PowerPlan {
        let model = std::mem::take(&mut self.model);
        // Fuses by key (the limiter carries their gains by key across epochs).
        let mut order: Vec<u32> = (0..u32::try_from(self.fuses.len()).unwrap_or(0)).collect();
        order.sort_by_key(|&f| self.fuses[f as usize].key);
        let mut remap = vec![NO_INDEX; self.fuses.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old as usize] = u32::try_from(new).unwrap_or(NO_INDEX);
        }
        let mut fuses: Vec<FuseRt> = order
            .iter()
            .map(|&f| self.fuses[f as usize].clone())
            .collect();
        for src in srcs.iter_mut() {
            if let Some(&f) = remap.get(src.fuse as usize) {
                src.fuse = f;
            }
        }
        let mut full_white = vec![0.0f64; self.psus.len()];
        let mut unzoned = 0u64;
        for seg in segments {
            let Some(src) = srcs.get(usize::from(seg.power)) else {
                continue;
            };
            if let Some(f) = fuses.get_mut(src.fuse as usize) {
                f.quiescent_ma += seg.count as f32 * src.quiescent_ma;
            }
            let Some(z) = self.zones.get_mut(src.zone as usize) else {
                if src.fuse == NO_INDEX {
                    unzoned += u64::from(seg.count);
                }
                continue;
            };
            z.quiescent_ma += seg.count as f32 * src.quiescent_ma;
            let channels = layouts.get(usize::from(seg.layout)).map_or(0, |l| {
                l.emitters
                    .iter()
                    .filter(|e| !matches!(e, Emitter::Fixed(_)))
                    .count()
            });
            if let Some(fw) = full_white.get_mut(z.psu as usize) {
                *fw += f64::from(seg.count)
                    * (f64::from(src.quiescent_ma) + channels as f64 * f64::from(src.ma));
            }
        }
        let limiting = self.psus.iter().any(|p| p.enabled);
        if limiting && unzoned > 0 {
            self.diags.push(
                Diagnostic::warning(
                    "W0430",
                    format!(
                        "{unzoned} output pixel(s) have no power injection zone and are not \
                         limited while power limiting is enabled"
                    ),
                )
                .with_target("/stage/power".to_owned())
                .with_epoch(self.epoch),
            );
        }
        for (p, psu) in self.psus.iter().enumerate() {
            let fw = full_white.get(p).copied().unwrap_or(0.0);
            if psu.enabled && f64::from(psu.limit_ma) < 0.5 * fw {
                let name = model.psus.get(p).map_or("", |m| m.name.as_str());
                self.diags.push(
                    Diagnostic::warning(
                        "W0431",
                        format!(
                            "PSU {name:?}: usable {:.1} A is below half the estimated full-white \
                             current {:.1} A; the limiter will be very active",
                            psu.limit_ma / A_TO_MA,
                            fw as f32 / A_TO_MA
                        ),
                    )
                    .with_target("/stage/power".to_owned())
                    .with_epoch(self.epoch),
                );
            }
        }
        // Zone fuse lists (fuse order).
        let mut zone_fuses = Vec::with_capacity(fuses.len());
        for (z, zone) in self.zones.iter_mut().enumerate() {
            let start = u32::try_from(zone_fuses.len()).unwrap_or(NO_INDEX);
            for (f, fuse) in fuses.iter().enumerate() {
                if fuse.zone as usize == z {
                    zone_fuses.push(u32::try_from(f).unwrap_or(NO_INDEX));
                }
            }
            zone.fuses = start..u32::try_from(zone_fuses.len()).unwrap_or(NO_INDEX);
        }
        // PSU zone lists (zones are sorted by id; lists keep that order).
        let mut psu_zones = Vec::with_capacity(self.zones.len());
        for (p, psu) in self.psus.iter_mut().enumerate() {
            let start = u32::try_from(psu_zones.len()).unwrap_or(NO_INDEX);
            for (z, zone) in self.zones.iter().enumerate() {
                if zone.psu as usize == p {
                    psu_zones.push(u32::try_from(z).unwrap_or(NO_INDEX));
                }
            }
            psu.zones = start..u32::try_from(psu_zones.len()).unwrap_or(NO_INDEX);
        }
        let global_cap_ma = match model.global_cap_a {
            Some(a) if finite_nonneg(a) => Some(a * A_TO_MA),
            Some(a) => {
                self.diags.push(
                    Diagnostic::error("E0432", format!("global cap {a} A is not valid; ignored"))
                        .with_target("/stage/power".to_owned())
                        .with_epoch(self.epoch),
                );
                None
            }
            None => None,
        };
        let mut time_s = |ms: f32, what: &str| {
            if finite_nonneg(ms) {
                ms / 1000.0
            } else {
                self.diags.push(
                    Diagnostic::error("E0432", format!("{what} {ms} ms is not valid; 0 is used"))
                        .with_target("/stage/power".to_owned())
                        .with_epoch(self.epoch),
                );
                0.0
            }
        };
        let release_s = time_s(model.release_ms, "release time");
        let attack_s = time_s(model.attack_ms, "attack time");
        // 04 §6.3: the attack is not a safety function and applies to estimate-only PSUs only;
        // everything that limits attacks instantly (Invariant P1).
        let limiting = self.zones.iter().any(|z| z.mode != ZoneMode::EstimateOnly)
            || fuses.iter().any(|f| f.applied);
        if attack_s > 0.0 && limiting {
            let names: Vec<&str> = model
                .psus
                .iter()
                .zip(&self.psus)
                .filter(|(_, p)| p.enabled)
                .map(|(m, _)| m.name.as_str())
                .collect();
            let what = if names.is_empty() {
                "zone and port fuse limits".to_owned()
            } else {
                format!("PSU(s) {}", names.join(", "))
            };
            self.diags.push(
                Diagnostic::warning(
                    "W0436",
                    format!(
                        "attack time {} ms is ignored for {what}: limiting always attacks \
                         instantly; the attack only smooths estimate-only PSUs",
                        model.attack_ms
                    ),
                )
                .with_target("/stage/power".to_owned())
                .with_epoch(self.epoch),
            );
        }
        diags.append(&mut self.diags);
        const { assert!(LIMIT_CLASSES == 8) };
        PowerPlan {
            zones: self.zones.into(),
            psus: self.psus.into(),
            psu_zones: psu_zones.into(),
            fuses: fuses.into(),
            zone_fuses: zone_fuses.into(),
            global_cap_ma,
            attack_s,
            release_s,
        }
    }
}
