//! Power estimation and limiting (04 §6): the compiled [`PowerPlan`], the per-pixel current
//! model of pass A, and the limiter that turns zone current sums into per-zone, per-class
//! gains for pass B.
//!
//! This module is the **reference**: the GPU colour path (`COLOR_WGSL`, 04 §5.10) mirrors
//! every function here operation for operation, so the CPU and GPU limiters compute the same
//! gains from the same sums. The rules that make that possible:
//!
//! * per-pixel current is quantized to fixed point (`mA × 16`, [`MA_FIXED_SCALE`]) with
//!   `ceil` (the estimate never under-counts) and capped at [`MAX_PIXEL_UNITS`]; zone sums
//!   are exact unsigned 64-bit integers, so their value does not depend on summation order
//!   or thread scheduling (the GPU adds 32-bit words with an explicit carry);
//! * every float reduction runs in a fixed order (classes `0..8`, zones in plan order, PSUs
//!   in plan order), and the order of operations below is the order the WGSL uses.
//!
//! Semantics (04 §6.3, with the choices documented in 04 §6.3 "Implementation notes"):
//! zone stage → PSU stage → global cap → smoothing (instant attack, linear release).

/// Priority classes (04 §6.3: classes `0..8`; class 0 is reduced first).
pub const LIMIT_CLASSES: usize = 8;
/// Fixed-point scale of the current sums: units of 1/16 mA (04 §5.10).
pub const MA_FIXED_SCALE: f32 = 16.0;
/// Largest per-pixel current, in fixed-point units (4095.9 mA). Keeps a 256-pixel workgroup
/// sum inside 32 bits on the GPU; the plan compiler warns about ICs whose model exceeds it.
pub const MAX_PIXEL_UNITS: u32 = 65_535;
/// Most injection zones a plan limits (the rest are reported and not limited).
pub const MAX_POWER_ZONES: usize = 4096;
/// Most PSUs a plan limits.
pub const MAX_PSUS: usize = 1024;
/// "No zone" / "no PSU" index.
pub const NO_INDEX: u32 = u32::MAX;

/// Limiting policy (04 §6.1 `LimitPolicy`), validated.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PolicyRt {
    /// Scale every class uniformly.
    Proportional,
    /// Reduce class 0 first, each class down to `floor` (in `[0, 1]`), then proportional.
    Priority {
        /// Floor in `[0, 1]`.
        floor: f32,
    },
}

/// How a zone takes part in limiting.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ZoneMode {
    /// Fed by a PSU with `enabled == false`: estimated only, never limited (04 §6.1).
    EstimateOnly,
    /// Its PSU is unknown: only the zone's own `max_a` limits it.
    ZoneOnly,
    /// Zone limit, then its PSU's limit, then the global cap.
    Full,
}

/// One injection zone of the plan.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneRt {
    /// Document id (`InjectionZoneId` as u128), for carrying limiter state across epochs.
    pub id: u128,
    /// PSU index ([`NO_INDEX`] when unknown).
    pub psu: u32,
    /// Zone limit in mA (`f32::INFINITY` when the zone has no `max_a`).
    pub limit_ma: f32,
    /// Quiescent current of the zone's pixels in mA (static, not limitable).
    pub quiescent_ma: f32,
    /// Policy of the zone stage (its PSU's, else the model default).
    pub policy: PolicyRt,
    /// Participation.
    pub mode: ZoneMode,
}

/// One PSU of the plan.
#[derive(Clone, Debug, PartialEq)]
pub struct PsuRt {
    /// `rated · derate` in mA.
    pub limit_ma: f32,
    /// Policy of the PSU stage.
    pub policy: PolicyRt,
    /// Limiting enabled (else every zone it feeds is estimate-only).
    pub enabled: bool,
    /// Range of [`PowerPlan::psu_zones`] holding this PSU's zones.
    pub zones: std::ops::Range<u32>,
}

/// Compiled power model of one plan (04 §6). Zones are sorted by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PowerPlan {
    /// Zones (sorted by `id`).
    pub zones: Box<[ZoneRt]>,
    /// PSUs.
    pub psus: Box<[PsuRt]>,
    /// Zone indices grouped by PSU (`PsuRt::zones` ranges).
    pub psu_zones: Box<[u32]>,
    /// Global cap in mA (`None`: no cap).
    pub global_cap_ma: Option<f32>,
    /// Linear release time in seconds (`<= 0`: instant release).
    pub release_s: f32,
}

impl PowerPlan {
    /// True if any zone can be limited: only then do the colour passes estimate current and
    /// apply gains (otherwise the pipeline is the single-pass encode, byte for byte).
    #[must_use]
    pub fn limits(&self) -> bool {
        self.zones.iter().any(|z| z.mode != ZoneMode::EstimateOnly)
    }

    /// Number of `(zone, class)` sums and gains.
    #[must_use]
    pub fn cells(&self) -> usize {
        self.zones.len() * LIMIT_CLASSES
    }
}

/// Fixed-point current of one pixel (stage 8): `ceil(Σ duty · ma · 16)`, capped at
/// [`MAX_PIXEL_UNITS`]. `ma` is the current per channel at duty 1 (all channels of an IC
/// draw the same current in the 04 §6.2 model). Non-finite → 0.
#[inline]
#[must_use]
pub fn pixel_units(duties: [f32; 4], ma: f32) -> u32 {
    let s = duties[0] + duties[1] + duties[2] + duties[3];
    let x = (s * ma * MA_FIXED_SCALE).ceil();
    if x.is_finite() && x > 0.0 {
        // `x` is in (0, MAX_PIXEL_UNITS] after `min`, so the cast is exact.
        x.min(MAX_PIXEL_UNITS as f32) as u32
    } else {
        0
    }
}

/// mA per unit of the high word of a fixed-point sum (`2³² / 16 = 2²⁸`, exact in f32).
pub const HI_WORD_MA: f32 = (1u32 << 28) as f32;

/// A fixed-point sum in mA, computed exactly as the GPU does from its two 32-bit words.
#[inline]
#[must_use]
pub fn sum_ma(units: u64) -> f32 {
    let hi = (units >> 32) as u32;
    let lo = units as u32;
    hi as f32 * HI_WORD_MA + lo as f32 * 0.0625
}

/// Zone or PSU stage (04 §6.3 `solve`): the per-class scale that brings `iq + Σ t·i` down to
/// `l`. `i` are the classes' variable currents, `iq` the quiescent part (never scaled).
/// With no variable current there is nothing to scale and the scale is 1.
#[must_use]
pub fn solve(policy: PolicyRt, i: &[f32; LIMIT_CLASSES], iq: f32, l: f32) -> [f32; LIMIT_CLASSES] {
    let mut t = [1.0f32; LIMIT_CLASSES];
    let mut iv = 0.0f32;
    for x in i {
        iv += *x;
    }
    if iq + iv <= l || iv <= 0.0 {
        return t;
    }
    match policy {
        PolicyRt::Proportional => {
            let s = ((l - iq) / iv).max(0.0);
            t = [s; LIMIT_CLASSES];
        }
        PolicyRt::Priority { floor } => {
            let mut excess = iq + iv - l;
            for c in 0..LIMIT_CLASSES {
                let reducible = i[c] * (1.0 - floor);
                let cut = excess.min(reducible);
                if i[c] > 0.0 {
                    t[c] = 1.0 - cut / i[c];
                }
                excess -= cut;
                if excess <= 0.0 {
                    break;
                }
            }
            if excess > 0.0 {
                // Floors are not enough: proportional on what is left, over every class.
                let mut denom = 0.0f32;
                for c in 0..LIMIT_CLASSES {
                    denom += t[c] * i[c];
                }
                if denom > 0.0 {
                    let s = ((l - iq) / denom).max(0.0);
                    for x in &mut t {
                        *x *= s;
                    }
                }
            }
        }
    }
    t
}

/// Limiter state of one plan: the smoothed gains `g[zone · 8 + class]` (04 §6.3), and the
/// scratch the limiter needs, preallocated for [`MAX_POWER_ZONES`] / [`MAX_PSUS`] so Render
/// never allocates. Gains follow their zone **id** across epochs ([`Self::adopt`]).
#[derive(Clone, Debug)]
pub struct LimiterState {
    /// Zone ids of the plan the gains belong to (sorted, like the plan's zones).
    ids: Box<[u128]>,
    zones: usize,
    gains: Box<[f32]>,
    /// Scratch: carry copies, zone targets, PSU scales.
    old_ids: Box<[u128]>,
    old_gains: Box<[f32]>,
    t: Box<[f32]>,
    psu_u: Box<[f32]>,
    psu_q: Box<[f32]>,
    psu_v: Box<[f32]>,
    /// Pass A sums of the last frame (`zone · 8 + class`, fixed-point units).
    sums: Box<[u64]>,
}

impl Default for LimiterState {
    fn default() -> Self {
        Self::new()
    }
}

impl LimiterState {
    /// State with room for [`MAX_POWER_ZONES`] zones and [`MAX_PSUS`] PSUs (allocates; build
    /// it off the RT thread).
    #[must_use]
    pub fn new() -> Self {
        let cells = MAX_POWER_ZONES * LIMIT_CLASSES;
        Self {
            ids: vec![0; MAX_POWER_ZONES].into(),
            zones: 0,
            gains: vec![1.0; cells].into(),
            old_ids: vec![0; MAX_POWER_ZONES].into(),
            old_gains: vec![1.0; cells].into(),
            t: vec![1.0; cells].into(),
            psu_u: vec![1.0; MAX_PSUS * LIMIT_CLASSES].into(),
            psu_q: vec![0.0; MAX_PSUS].into(),
            psu_v: vec![0.0; MAX_PSUS].into(),
            sums: vec![0; cells].into(),
        }
    }

    /// Makes the state follow `plan` (no-op when it already does): gains of zones whose id
    /// survives are kept, new zones start at 1. RT-safe (merge of two sorted id lists).
    pub fn adopt(&mut self, plan: &PowerPlan) {
        let n = plan.zones.len().min(MAX_POWER_ZONES);
        if n == self.zones
            && plan
                .zones
                .iter()
                .zip(&self.ids[..n])
                .all(|(z, id)| z.id == *id)
        {
            return;
        }
        let old = self.zones;
        self.old_ids[..old].copy_from_slice(&self.ids[..old]);
        self.old_gains[..old * LIMIT_CLASSES].copy_from_slice(&self.gains[..old * LIMIT_CLASSES]);
        let mut j = 0usize;
        for (z, zone) in plan.zones.iter().take(n).enumerate() {
            while j < old && self.old_ids[j] < zone.id {
                j += 1;
            }
            let row = &mut self.gains[z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES];
            if j < old && self.old_ids[j] == zone.id {
                row.copy_from_slice(&self.old_gains[j * LIMIT_CLASSES..(j + 1) * LIMIT_CLASSES]);
            } else {
                row.fill(1.0);
            }
            self.ids[z] = zone.id;
        }
        self.zones = n;
    }

    /// Resets every gain to 1 (blackout release, tests).
    pub fn reset(&mut self) {
        self.gains.fill(1.0);
    }

    /// Gains `g[zone · 8 + class]` of the adopted plan.
    #[must_use]
    pub fn gains(&self) -> &[f32] {
        &self.gains[..self.zones * LIMIT_CLASSES]
    }

    /// Mutable gains (the GPU path writes back the gains it read back).
    pub fn gains_mut(&mut self) -> &mut [f32] {
        &mut self.gains[..self.zones * LIMIT_CLASSES]
    }

    /// Gain of `(zone, class)` (1 outside the plan).
    #[inline]
    #[must_use]
    pub fn gain(&self, zone: u32, class: u8) -> f32 {
        if zone == NO_INDEX || zone as usize >= self.zones {
            return 1.0;
        }
        self.gains
            .get(zone as usize * LIMIT_CLASSES + usize::from(class) % LIMIT_CLASSES)
            .copied()
            .unwrap_or(1.0)
    }

    /// Pass A sums, cleared for a new frame.
    pub fn begin_sums(&mut self) -> &mut [u64] {
        let s = &mut self.sums[..self.zones * LIMIT_CLASSES];
        s.fill(0);
        s
    }

    /// Pass A sums of the last frame.
    #[must_use]
    pub fn sums(&self) -> &[u64] {
        &self.sums[..self.zones * LIMIT_CLASSES]
    }

    /// Runs the limiter on the current sums (04 §6.3): zone stage, PSU stage, global cap and
    /// smoothing over `dt` seconds; the new gains replace the old. RT-safe.
    pub fn update(&mut self, plan: &PowerPlan, dt: f32) {
        let nz = self.zones.min(plan.zones.len());
        let np = plan.psus.len().min(MAX_PSUS);
        // Zone stage.
        for (z, zone) in plan.zones.iter().take(nz).enumerate() {
            let i = zone_currents(&self.sums, z);
            let t = match zone.mode {
                ZoneMode::EstimateOnly => [1.0; LIMIT_CLASSES],
                ZoneMode::ZoneOnly | ZoneMode::Full => {
                    solve(zone.policy, &i, zone.quiescent_ma, zone.limit_ma)
                }
            };
            self.t[z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES].copy_from_slice(&t);
        }
        // PSU stage.
        for (p, psu) in plan.psus.iter().take(np).enumerate() {
            let mut ip = [0.0f32; LIMIT_CLASSES];
            let mut iq = 0.0f32;
            let mut u = [1.0f32; LIMIT_CLASSES];
            if psu.enabled {
                for k in psu.zones.clone() {
                    let Some(&z) = plan.psu_zones.get(k as usize) else {
                        continue;
                    };
                    let z = z as usize;
                    if z >= nz {
                        continue;
                    }
                    let i = zone_currents(&self.sums, z);
                    for c in 0..LIMIT_CLASSES {
                        ip[c] += self.t[z * LIMIT_CLASSES + c] * i[c];
                    }
                    iq += plan.zones[z].quiescent_ma;
                }
                let mut tot = iq;
                for x in &ip {
                    tot += *x;
                }
                if tot > psu.limit_ma {
                    u = solve(psu.policy, &ip, iq, psu.limit_ma);
                }
            }
            let mut v = 0.0f32;
            for c in 0..LIMIT_CLASSES {
                v += u[c] * ip[c];
            }
            self.psu_u[p * LIMIT_CLASSES..(p + 1) * LIMIT_CLASSES].copy_from_slice(&u);
            self.psu_q[p] = iq;
            self.psu_v[p] = v;
        }
        // Global cap over the enabled PSUs.
        let mut s = 1.0f32;
        if let Some(cap) = plan.global_cap_ma {
            let mut q = 0.0f32;
            let mut v = 0.0f32;
            for p in 0..np {
                q += self.psu_q[p];
                v += self.psu_v[p];
            }
            if q + v > cap && v > 0.0 {
                s = ((cap - q) / v).max(0.0);
            }
        }
        // Combine and smooth.
        let rel = if plan.release_s > 0.0 {
            dt.max(0.0) / plan.release_s
        } else {
            f32::MAX
        };
        for (z, zone) in plan.zones.iter().take(nz).enumerate() {
            let p = zone.psu as usize;
            let full = zone.mode == ZoneMode::Full && p < np;
            for c in 0..LIMIT_CLASSES {
                let k = z * LIMIT_CLASSES + c;
                let mut t = self.t[k];
                if full {
                    t *= self.psu_u[p * LIMIT_CLASSES + c];
                    t *= s;
                }
                self.gains[k] = smooth(self.gains[k], t, rel);
            }
        }
    }
}

/// Variable current per class of zone `z`, in mA.
#[inline]
fn zone_currents(sums: &[u64], z: usize) -> [f32; LIMIT_CLASSES] {
    let mut i = [0.0f32; LIMIT_CLASSES];
    for (c, x) in i.iter_mut().enumerate() {
        *x = sum_ma(sums.get(z * LIMIT_CLASSES + c).copied().unwrap_or(0));
    }
    i
}

/// Smoothing (04 §6.3): instant attack, linear release by `rel` per frame (`rel` =
/// `dt / release_s`, so a release from 0 to 1 takes `release_s`).
#[inline]
#[must_use]
pub fn smooth(g: f32, t: f32, rel: f32) -> f32 {
    if t < g { t } else { t.min(g + rel) }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn plan(zone_limit: f32, psu_limit: f32, policy: PolicyRt) -> PowerPlan {
        PowerPlan {
            zones: vec![ZoneRt {
                id: 1,
                psu: 0,
                limit_ma: zone_limit,
                quiescent_ma: 10.0,
                policy,
                mode: ZoneMode::Full,
            }]
            .into(),
            psus: vec![PsuRt {
                limit_ma: psu_limit,
                policy,
                enabled: true,
                zones: 0..1,
            }]
            .into(),
            psu_zones: vec![0].into(),
            global_cap_ma: None,
            release_s: 0.5,
        }
    }

    fn est(plan: &PowerPlan, st: &LimiterState) -> f32 {
        let mut tot = plan.zones[0].quiescent_ma;
        for c in 0..LIMIT_CLASSES {
            tot += st.gains()[c] * sum_ma(st.sums()[c]);
        }
        tot
    }

    #[test]
    fn pixel_units_ceil_and_cap() {
        assert_eq!(pixel_units([0.0; 4], 20.0), 0);
        assert_eq!(pixel_units([1.0, 0.0, 0.0, 0.0], 20.0), 320);
        assert_eq!(pixel_units([0.001, 0.0, 0.0, 0.0], 20.0), 1);
        assert_eq!(pixel_units([1.0; 4], 2000.0), MAX_PIXEL_UNITS);
        assert_eq!(pixel_units([f32::NAN, 0.0, 0.0, 0.0], 20.0), 0);
        // Exact by construction (multiples of 1/16 mA and of 2²⁸ mA): compare bit patterns.
        assert_eq!(sum_ma(320).to_bits(), 20.0f32.to_bits());
        assert_eq!(
            sum_ma((3u64 << 32) | 16).to_bits(),
            (3.0 * HI_WORD_MA + 1.0).to_bits()
        );
    }

    #[test]
    fn proportional_and_instant_attack_linear_release() {
        let p = plan(f32::INFINITY, 1010.0, PolicyRt::Proportional);
        let mut st = LimiterState::new();
        st.adopt(&p);
        st.begin_sums()[0] = 2000 * 16;
        st.update(&p, 1.0 / 60.0);
        assert!((st.gains()[0] - 0.5).abs() < 1e-6, "{}", st.gains()[0]);
        assert!(est(&p, &st) <= 1010.0 + 1e-3);
        // Content drops: gain releases linearly (1/30 per frame at 0.5 s).
        st.begin_sums()[0] = 100 * 16;
        st.update(&p, 1.0 / 60.0);
        assert!((st.gains()[0] - (0.5 + 1.0 / 30.0)).abs() < 1e-5);
        // Back up: instant attack.
        st.begin_sums()[0] = 4000 * 16;
        st.update(&p, 1.0 / 60.0);
        assert!((st.gains()[0] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn priority_cuts_class_zero_first() {
        let p = plan(1010.0, f32::INFINITY, PolicyRt::Priority { floor: 0.2 });
        let mut st = LimiterState::new();
        st.adopt(&p);
        let s = st.begin_sums();
        s[0] = 500 * 16;
        s[1] = 1000 * 16;
        st.update(&p, 0.0);
        // Excess 500: class 0 can give 400 (to its floor), class 1 gives the remaining 100.
        assert!((st.gains()[0] - 0.2).abs() < 1e-6);
        assert!((st.gains()[1] - 0.9).abs() < 1e-6);
        assert_eq!(st.gains()[2], 1.0);
    }

    #[test]
    fn adopt_carries_by_id() {
        let mut p = plan(f32::INFINITY, 1010.0, PolicyRt::Proportional);
        let mut st = LimiterState::new();
        st.adopt(&p);
        st.gains_mut()[0] = 0.3;
        let mut z0 = p.zones[0].clone();
        z0.id = 0;
        let z1 = p.zones[0].clone();
        p.zones = vec![z0, z1].into();
        st.adopt(&p);
        assert_eq!(st.gains()[0], 1.0, "new zone");
        assert_eq!(st.gains()[LIMIT_CLASSES], 0.3, "carried by id");
    }

    proptest! {
        /// Invariant P1 (04 §6.3): after limiting, the estimate is within the limit in the
        /// same frame whenever the quiescent part alone fits.
        #[test]
        fn p1_holds(
            a in 0u64..200_000, b in 0u64..200_000, c in 0u64..200_000,
            lim in 50.0f32..5000.0, prio in any::<bool>(), floor in 0.0f32..1.0,
        ) {
            let policy = if prio { PolicyRt::Priority { floor } } else { PolicyRt::Proportional };
            let p = plan(lim, lim * 1.5, policy);
            let mut st = LimiterState::new();
            st.adopt(&p);
            let s = st.begin_sums();
            s[0] = a;
            s[3] = b;
            s[7] = c;
            st.update(&p, 1.0 / 60.0);
            prop_assert!(est(&p, &st) <= lim * (1.0 + 1e-5) + 1e-3, "{} > {lim}", est(&p, &st));
            for g in st.gains() {
                prop_assert!((0.0..=1.0).contains(g));
            }
        }
    }
}
