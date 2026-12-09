//! Power model compile (04 §6): the stage's PSUs, injection zones and limits become the plan's
//! [`PowerPlan`]; every segment gets a [`crate::plan::PowerSrc`] (zone, class, current model).
//!
//! Diagnostics (04 §4.7):
//!
//! | Code | Severity | Meaning |
//! |---|---|---|
//! | W0430 | warning | pixels with no injection zone while a PSU limits (they are not limited) |
//! | W0431 | warning | a PSU's usable current is below half the estimated full-white current |
//! | E0432 | error | invalid power-model value (non-finite / negative rating, derate, limit, floor): that PSU is estimate-only, that zone limit is ignored |
//! | E0433 | error | a zone names an unknown PSU (only the zone's own limit applies), or a port an unknown zone (not limited) |
//! | W0434 | warning | more zones / PSUs than the limiter holds (the excess is not limited) |
//! | W0435 | warning | an IC's current model exceeds the per-pixel range (the estimate is clamped) |

use std::collections::HashMap;

use lux_color::power::{
    LIMIT_CLASSES, MAX_POWER_ZONES, MAX_PSUS, NO_INDEX, PolicyRt, PowerPlan, PsuRt, ZoneMode,
    ZoneRt,
};
use lux_core::Diagnostic;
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
            });
        }
        Self {
            epoch,
            zones,
            psus,
            zone_index,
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

    /// The plan's power model: quiescent current per zone from its segments, PSU zone lists,
    /// and the W0430 / W0431 checks.
    pub(crate) fn finish(
        mut self,
        segments: &[Segment],
        srcs: &[PowerSrc],
        layouts: &[ChannelLayout],
        diags: &mut Vec<Diagnostic>,
    ) -> PowerPlan {
        let model = std::mem::take(&mut self.model);
        let mut full_white = vec![0.0f64; self.psus.len()];
        let mut unzoned = 0u64;
        for seg in segments {
            let Some(src) = srcs.get(usize::from(seg.power)) else {
                continue;
            };
            let Some(z) = self.zones.get_mut(src.zone as usize) else {
                unzoned += u64::from(seg.count);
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
        let release_s = if model.release_ms.is_finite() {
            (model.release_ms / 1000.0).max(0.0)
        } else {
            0.0
        };
        diags.append(&mut self.diags);
        const { assert!(LIMIT_CLASSES == 8) };
        PowerPlan {
            zones: self.zones.into(),
            psus: self.psus.into(),
            psu_zones: psu_zones.into(),
            global_cap_ma,
            release_s,
        }
    }
}
