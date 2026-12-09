//! Power estimation and limiting (04 §6): the compiled [`PowerPlan`], the per-pixel current
//! model of pass A, the limiter that turns current sums into per-zone, per-class and per-port
//! gains for pass B, and the per-PSU meters (04 §6.5).
//!
//! This module is the **reference**: the GPU colour path (`COLOR_WGSL`, 04 §5.10) mirrors
//! every function here operation for operation, so the CPU and GPU limiters compute the same
//! gains from the same sums. The rules that make that possible:
//!
//! * per-pixel current is quantized to fixed point (`mA × 16`, [`MA_FIXED_SCALE`]) with
//!   `ceil` (the estimate never under-counts) and capped at [`MAX_PIXEL_UNITS`]; current sums
//!   are exact unsigned 64-bit integers, so their value does not depend on summation order
//!   or thread scheduling (the GPU adds 32-bit words with an explicit carry);
//! * every float reduction runs in a fixed order (classes `0..8`, fuses, zones and PSUs in
//!   plan order), and the order of operations below is the order the WGSL uses.
//!
//! Semantics (04 §6.3, with the choices documented in 04 §6.3 "Implementation notes"):
//! port fuse stage → zone stage → PSU stage → global cap → smoothing (instant attack, linear
//! release; a linear `attack_ms` only on estimate-only PSUs, whose gains are advisory).
//!
//! **Cells.** Pass A adds every estimated pixel to exactly one sum cell: a pixel of a port with
//! a fuse limit (`PortOutput.max_current_a`) to its fuse's cell, any other zoned pixel to its
//! `(zone, class)` cell. Sums and gains share the layout `[zone · 8 + class | zones · 8 +
//! fuse]` ([`PowerPlan::cells`]). A pixel's gain is its `(zone, class)` gain times its fuse
//! gain, each only where it is applied ([`SrcCells`]).

use lux_core::rt::PsuMeter;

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
/// Most port fuses (`PortOutput.max_current_a`) a plan limits.
pub const MAX_FUSES: usize = 4096;
/// Most sum / gain cells of a plan.
pub const MAX_CELLS: usize = MAX_POWER_ZONES * LIMIT_CLASSES + MAX_FUSES;
/// "No zone" / "no PSU" / "no cell" index.
pub const NO_INDEX: u32 = u32::MAX;
/// mA per A.
const MA_PER_A: f32 = 1000.0;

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
    /// Fed by a PSU with `enabled == false` (or an invalid rating): estimated, never limited
    /// (04 §6.1). Its gains are advisory (meters only) and smoothed with `attack_ms`.
    EstimateOnly,
    /// Its PSU is unknown: only the zone's own `max_a` (and its ports' fuses) limit it.
    ZoneOnly,
    /// Port fuses, zone limit, then its PSU's limit, then the global cap.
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
    /// Range of [`PowerPlan::zone_fuses`] holding the fuses of this zone's ports.
    pub fuses: std::ops::Range<u32>,
}

/// One PSU of the plan.
#[derive(Clone, Debug, PartialEq)]
pub struct PsuRt {
    /// Document id (`PsuId` as u128), reported in the meters.
    pub id: u128,
    /// Supply voltage (V) for the meters' watts (0 when not valid).
    pub voltage_v: f32,
    /// `rated · derate` in mA (`f32::INFINITY` when the rating is invalid).
    pub limit_ma: f32,
    /// Policy of the PSU stage.
    pub policy: PolicyRt,
    /// Limiting enabled (else every zone it feeds is estimate-only).
    pub enabled: bool,
    /// Range of [`PowerPlan::psu_zones`] holding this PSU's zones.
    pub zones: std::ops::Range<u32>,
}

/// One port fuse of the plan (`PortOutput.max_current_a`, 04 §3): the current of one port.
#[derive(Clone, Debug, PartialEq)]
pub struct FuseRt {
    /// Controller id (as u128) and physical port number: the key that carries the fuse's
    /// gain across epochs (fuses are sorted by it).
    pub key: (u128, u16),
    /// Zone index of the port ([`NO_INDEX`]: the port has no zone; only the fuse limits it).
    pub zone: u32,
    /// Priority class of the port, `0..8`.
    pub class: u8,
    /// Fuse limit in mA.
    pub limit_ma: f32,
    /// Quiescent current of the port's pixels in mA.
    pub quiescent_ma: f32,
    /// The fuse limits the output (false under an estimate-only zone: advisory only).
    pub applied: bool,
}

/// Compiled power model of one plan (04 §6). Zones are sorted by id, fuses by key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PowerPlan {
    /// Zones (sorted by `id`).
    pub zones: Box<[ZoneRt]>,
    /// PSUs.
    pub psus: Box<[PsuRt]>,
    /// Zone indices grouped by PSU (`PsuRt::zones` ranges).
    pub psu_zones: Box<[u32]>,
    /// Port fuses (sorted by `key`).
    pub fuses: Box<[FuseRt]>,
    /// Fuse indices grouped by zone (`ZoneRt::fuses` ranges), in fuse order.
    pub zone_fuses: Box<[u32]>,
    /// Global cap in mA (`None`: no cap).
    pub global_cap_ma: Option<f32>,
    /// Linear attack time of estimate-only gains in seconds (`<= 0`: instant). Limiting gains
    /// always attack instantly (04 §6.3, Invariant P1).
    pub attack_s: f32,
    /// Linear release time in seconds (`<= 0`: instant release).
    pub release_s: f32,
}

/// The cells of one power source: where pass A sums its pixels and which gains pass B applies.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SrcCells {
    /// Sum cell ([`NO_INDEX`]: not estimated).
    pub sum: u32,
    /// `(zone, class)` gain cell applied to the pixels ([`NO_INDEX`]: none).
    pub zone_gain: u32,
    /// Fuse gain cell applied to the pixels ([`NO_INDEX`]: none).
    pub fuse_gain: u32,
}

impl SrcCells {
    /// Neither estimated nor limited.
    pub const NONE: Self = Self {
        sum: NO_INDEX,
        zone_gain: NO_INDEX,
        fuse_gain: NO_INDEX,
    };
}

impl PowerPlan {
    /// True if any zone or fuse limits the output: only then does pass B apply gains.
    #[must_use]
    pub fn limits(&self) -> bool {
        self.zones.iter().any(|z| z.mode != ZoneMode::EstimateOnly)
            || self.fuses.iter().any(|f| f.applied)
    }

    /// True if the colour passes estimate current (any zone or fuse: the limiter runs for the
    /// gains and the meters). Otherwise the pipeline is the single-pass encode, byte for byte.
    #[must_use]
    pub fn estimates(&self) -> bool {
        !self.zones.is_empty() || !self.fuses.is_empty()
    }

    /// Number of sum and gain cells (`zones · 8 + fuses`).
    #[must_use]
    pub fn cells(&self) -> usize {
        self.zones.len() * LIMIT_CLASSES + self.fuses.len()
    }

    /// Cells of a source in `zone` ([`NO_INDEX`]: none) with priority `class` and port fuse
    /// `fuse` ([`NO_INDEX`]: none).
    #[must_use]
    pub fn src_cells(&self, zone: u32, class: u8, fuse: u32) -> SrcCells {
        let nz = self.zones.len();
        let fuse_cell = |f: usize| u32::try_from(nz * LIMIT_CLASSES + f).unwrap_or(NO_INDEX);
        let zone_cell = |z: usize| {
            u32::try_from(z * LIMIT_CLASSES + usize::from(class) % LIMIT_CLASSES)
                .unwrap_or(NO_INDEX)
        };
        let z = self.zones.get(zone as usize).map(|zr| (zone as usize, zr));
        let f = self.fuses.get(fuse as usize).map(|fr| (fuse as usize, fr));
        let sum = match (f, z) {
            (Some((f, _)), _) => fuse_cell(f),
            (None, Some((z, _))) => zone_cell(z),
            (None, None) => NO_INDEX,
        };
        SrcCells {
            sum,
            zone_gain: match z {
                Some((z, zr)) if zr.mode != ZoneMode::EstimateOnly => zone_cell(z),
                _ => NO_INDEX,
            },
            fuse_gain: match f {
                Some((f, fr)) if fr.applied => fuse_cell(f),
                _ => NO_INDEX,
            },
        }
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

/// Port fuse stage: the scale that brings one port's `iq + t·i` down to `l` (a port has one
/// class, so every policy is proportional here). 1 without variable current.
#[inline]
#[must_use]
pub fn solve_fuse(i: f32, iq: f32, l: f32) -> f32 {
    if iq + i <= l || i <= 0.0 {
        1.0
    } else {
        ((l - iq) / i).max(0.0)
    }
}

/// Limiter state of one plan: the smoothed gains of every cell (04 §6.3), the last frame's
/// sums, and the scratch the limiter needs, preallocated for [`MAX_POWER_ZONES`] zones,
/// [`MAX_FUSES`] fuses and [`MAX_PSUS`] PSUs so Render never allocates. Gains follow their
/// zone **id** and fuse **key** across epochs ([`Self::adopt`]).
#[derive(Clone, Debug)]
pub struct LimiterState {
    /// Zone ids of the plan the gains belong to (sorted, like the plan's zones).
    ids: Box<[u128]>,
    zones: usize,
    /// Fuse keys of the plan (sorted, like the plan's fuses).
    keys: Box<[(u128, u16)]>,
    fuses: usize,
    gains: Box<[f32]>,
    /// Scratch: carry copies, zone targets and fuse-limited currents, fuse targets, PSU scales.
    old_ids: Box<[u128]>,
    old_keys: Box<[(u128, u16)]>,
    old_gains: Box<[f32]>,
    t: Box<[f32]>,
    iz: Box<[f32]>,
    tf: Box<[f32]>,
    psu_u: Box<[f32]>,
    psu_q: Box<[f32]>,
    psu_v: Box<[f32]>,
    /// Pass A sums of the last frame (cell layout, fixed-point units).
    sums: Box<[u64]>,
}

impl Default for LimiterState {
    fn default() -> Self {
        Self::new()
    }
}

impl LimiterState {
    /// State with room for [`MAX_POWER_ZONES`] zones, [`MAX_FUSES`] fuses and [`MAX_PSUS`]
    /// PSUs (allocates; build it off the RT thread).
    #[must_use]
    pub fn new() -> Self {
        let zone_cells = MAX_POWER_ZONES * LIMIT_CLASSES;
        Self {
            ids: vec![0; MAX_POWER_ZONES].into(),
            zones: 0,
            keys: vec![(0, 0); MAX_FUSES].into(),
            fuses: 0,
            gains: vec![1.0; MAX_CELLS].into(),
            old_ids: vec![0; MAX_POWER_ZONES].into(),
            old_keys: vec![(0, 0); MAX_FUSES].into(),
            old_gains: vec![1.0; MAX_CELLS].into(),
            t: vec![1.0; zone_cells].into(),
            iz: vec![0.0; zone_cells].into(),
            tf: vec![1.0; MAX_FUSES].into(),
            psu_u: vec![1.0; MAX_PSUS * LIMIT_CLASSES].into(),
            psu_q: vec![0.0; MAX_PSUS].into(),
            psu_v: vec![0.0; MAX_PSUS].into(),
            sums: vec![0; MAX_CELLS].into(),
        }
    }

    /// Number of cells of the adopted plan.
    #[must_use]
    pub fn cells(&self) -> usize {
        self.zones * LIMIT_CLASSES + self.fuses
    }

    /// True if the state follows `plan` (same zone ids and fuse keys).
    #[must_use]
    pub fn follows(&self, plan: &PowerPlan) -> bool {
        let nz = plan.zones.len().min(MAX_POWER_ZONES);
        let nf = plan.fuses.len().min(MAX_FUSES);
        nz == self.zones
            && nf == self.fuses
            && plan
                .zones
                .iter()
                .zip(&self.ids[..nz])
                .all(|(z, id)| z.id == *id)
            && plan
                .fuses
                .iter()
                .zip(&self.keys[..nf])
                .all(|(f, k)| f.key == *k)
    }

    /// Makes the state follow `plan` (no-op when it already does): gains of zones whose id
    /// and of fuses whose key survives are kept, new ones start at 1; the sums are cleared.
    /// RT-safe (merges of sorted lists).
    pub fn adopt(&mut self, plan: &PowerPlan) {
        if self.follows(plan) {
            return;
        }
        let nz = plan.zones.len().min(MAX_POWER_ZONES);
        let nf = plan.fuses.len().min(MAX_FUSES);
        let (old_z, old_f) = (self.zones, self.fuses);
        let old_cells = self.cells();
        self.old_ids[..old_z].copy_from_slice(&self.ids[..old_z]);
        self.old_keys[..old_f].copy_from_slice(&self.keys[..old_f]);
        self.old_gains[..old_cells].copy_from_slice(&self.gains[..old_cells]);
        let mut j = 0usize;
        for (z, zone) in plan.zones.iter().take(nz).enumerate() {
            while j < old_z && self.old_ids[j] < zone.id {
                j += 1;
            }
            let row = &mut self.gains[z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES];
            if j < old_z && self.old_ids[j] == zone.id {
                row.copy_from_slice(&self.old_gains[j * LIMIT_CLASSES..(j + 1) * LIMIT_CLASSES]);
            } else {
                row.fill(1.0);
            }
            self.ids[z] = zone.id;
        }
        let (base, old_base) = (nz * LIMIT_CLASSES, old_z * LIMIT_CLASSES);
        let mut j = 0usize;
        for (f, fuse) in plan.fuses.iter().take(nf).enumerate() {
            while j < old_f && self.old_keys[j] < fuse.key {
                j += 1;
            }
            self.gains[base + f] = if j < old_f && self.old_keys[j] == fuse.key {
                self.old_gains[old_base + j]
            } else {
                1.0
            };
            self.keys[f] = fuse.key;
        }
        self.zones = nz;
        self.fuses = nf;
        self.sums[..self.zones * LIMIT_CLASSES + self.fuses].fill(0);
    }

    /// Resets every gain to 1 (blackout release, tests).
    pub fn reset(&mut self) {
        self.gains.fill(1.0);
    }

    /// Gains of the adopted plan (cell layout, see the module docs).
    #[must_use]
    pub fn gains(&self) -> &[f32] {
        &self.gains[..self.cells()]
    }

    /// Mutable gains (the GPU path writes back the gains it read back).
    pub fn gains_mut(&mut self) -> &mut [f32] {
        let n = self.cells();
        &mut self.gains[..n]
    }

    /// Gain of one cell (1 outside the plan or for [`NO_INDEX`]).
    #[inline]
    #[must_use]
    pub fn cell_gain(&self, cell: u32) -> f32 {
        if cell == NO_INDEX || cell as usize >= self.cells() {
            return 1.0;
        }
        self.gains.get(cell as usize).copied().unwrap_or(1.0)
    }

    /// The gain pass B applies to the pixels of a source: its `(zone, class)` gain times its
    /// fuse gain, each where applied (the GPU's order of operations).
    #[inline]
    #[must_use]
    pub fn pixel_gain(&self, cells: SrcCells) -> f32 {
        let mut g = 1.0f32;
        if cells.zone_gain != NO_INDEX {
            g = self.cell_gain(cells.zone_gain);
        }
        if cells.fuse_gain != NO_INDEX {
            g *= self.cell_gain(cells.fuse_gain);
        }
        g
    }

    /// Pass A sums, cleared for a new frame.
    pub fn begin_sums(&mut self) -> &mut [u64] {
        let n = self.cells();
        let s = &mut self.sums[..n];
        s.fill(0);
        s
    }

    /// Pass A sums of the last frame.
    #[must_use]
    pub fn sums(&self) -> &[u64] {
        &self.sums[..self.cells()]
    }

    /// Mutable sums (the GPU path writes back the sums it read back).
    pub fn sums_mut(&mut self) -> &mut [u64] {
        let n = self.cells();
        &mut self.sums[..n]
    }

    /// Runs the limiter on the current sums (04 §6.3): port fuse stage, zone stage, PSU
    /// stage, global cap and smoothing over `dt` seconds; the new gains replace the old.
    /// Estimate-only zones (and the fuses under them) get advisory gains, smoothed with the
    /// plan's attack; everything that limits attacks instantly. RT-safe.
    pub fn update(&mut self, plan: &PowerPlan, dt: f32) {
        let nz = self.zones.min(plan.zones.len());
        let nf = self.fuses.min(plan.fuses.len());
        let np = plan.psus.len().min(MAX_PSUS);
        let fbase = self.zones * LIMIT_CLASSES;
        // Port fuse stage.
        for (f, fuse) in plan.fuses.iter().take(nf).enumerate() {
            let i = sum_ma(self.sums[fbase + f]);
            self.tf[f] = solve_fuse(i, fuse.quiescent_ma, fuse.limit_ma);
        }
        // Zone stage over the fuse-limited currents.
        for (z, zone) in plan.zones.iter().take(nz).enumerate() {
            let mut i = zone_currents(&self.sums, z);
            for k in zone.fuses.clone() {
                let Some(&f) = plan.zone_fuses.get(k as usize) else {
                    continue;
                };
                let f = f as usize;
                if f >= nf {
                    continue;
                }
                let c = usize::from(plan.fuses[f].class) % LIMIT_CLASSES;
                i[c] += self.tf[f] * sum_ma(self.sums[fbase + f]);
            }
            self.iz[z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES].copy_from_slice(&i);
            let t = solve(zone.policy, &i, zone.quiescent_ma, zone.limit_ma);
            self.t[z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES].copy_from_slice(&t);
        }
        // PSU stage (estimate-only PSUs too, for their advisory gains; only limiting PSUs
        // count towards the global cap).
        for (p, psu) in plan.psus.iter().take(np).enumerate() {
            let mut ip = [0.0f32; LIMIT_CLASSES];
            let mut iq = 0.0f32;
            let mut u = [1.0f32; LIMIT_CLASSES];
            for k in psu.zones.clone() {
                let Some(&z) = plan.psu_zones.get(k as usize) else {
                    continue;
                };
                let z = z as usize;
                if z >= nz {
                    continue;
                }
                let cells = z * LIMIT_CLASSES..(z + 1) * LIMIT_CLASSES;
                for ((x, t), i) in ip
                    .iter_mut()
                    .zip(&self.t[cells.clone()])
                    .zip(&self.iz[cells])
                {
                    *x += t * i;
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
            let mut v = 0.0f32;
            for c in 0..LIMIT_CLASSES {
                v += u[c] * ip[c];
            }
            self.psu_u[p * LIMIT_CLASSES..(p + 1) * LIMIT_CLASSES].copy_from_slice(&u);
            if psu.enabled {
                self.psu_q[p] = iq;
                self.psu_v[p] = v;
            } else {
                self.psu_q[p] = 0.0;
                self.psu_v[p] = 0.0;
            }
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
        let rel = rate(dt, plan.release_s);
        let att = rate(dt, plan.attack_s);
        for (z, zone) in plan.zones.iter().take(nz).enumerate() {
            let p = zone.psu as usize;
            let in_psu = p < np;
            let (full, advisory) = match zone.mode {
                ZoneMode::Full => (in_psu, false),
                ZoneMode::EstimateOnly => (false, true),
                ZoneMode::ZoneOnly => (false, false),
            };
            let a = if advisory { att } else { f32::MAX };
            for c in 0..LIMIT_CLASSES {
                let k = z * LIMIT_CLASSES + c;
                let mut t = self.t[k];
                if (full || advisory) && in_psu {
                    t *= self.psu_u[p * LIMIT_CLASSES + c];
                }
                if full {
                    t *= s;
                }
                self.gains[k] = smooth(self.gains[k], t, a, rel);
            }
        }
        for (f, fuse) in plan.fuses.iter().take(nf).enumerate() {
            let a = if fuse.applied { f32::MAX } else { att };
            let k = fbase + f;
            self.gains[k] = smooth(self.gains[k], self.tf[f], a, rel);
        }
    }

    /// The per-PSU meters (04 §6.5) of the current sums and gains into `out` (one per plan
    /// PSU, at most `out.len()`); returns the number written. Zeros when the state does not
    /// follow `plan`. RT-safe.
    pub fn meters(&self, plan: &PowerPlan, out: &mut [PsuMeter]) -> usize {
        let n = plan.psus.len().min(out.len());
        let follows = self.follows(plan);
        let nz = self.zones;
        let fbase = nz * LIMIT_CLASSES;
        for (psu, m) in plan.psus.iter().zip(out.iter_mut()).take(n) {
            let mut est = 0.0f32;
            let mut sent = 0.0f32;
            let mut gmin = 1.0f32;
            if follows {
                for k in psu.zones.clone() {
                    let Some(&z) = plan.psu_zones.get(k as usize) else {
                        continue;
                    };
                    let z = z as usize;
                    let Some(zone) = plan.zones.get(z).filter(|_| z < nz) else {
                        continue;
                    };
                    let applied = zone.mode != ZoneMode::EstimateOnly;
                    est += zone.quiescent_ma;
                    sent += zone.quiescent_ma;
                    for c in 0..LIMIT_CLASSES {
                        let i = sum_ma(self.sums[z * LIMIT_CLASSES + c]);
                        let g = self.gains[z * LIMIT_CLASSES + c];
                        est += i;
                        sent += if applied { g * i } else { i };
                        gmin = gmin.min(g);
                    }
                    for k in zone.fuses.clone() {
                        let Some(&f) = plan.zone_fuses.get(k as usize) else {
                            continue;
                        };
                        let f = f as usize;
                        if f >= self.fuses {
                            continue;
                        }
                        let c = usize::from(plan.fuses[f].class) % LIMIT_CLASSES;
                        let i = sum_ma(self.sums[fbase + f]);
                        let g = self.gains[z * LIMIT_CLASSES + c] * self.gains[fbase + f];
                        est += i;
                        sent += if applied { g * i } else { i };
                        gmin = gmin.min(g);
                    }
                }
            }
            let est_a = est / MA_PER_A;
            *m = PsuMeter {
                psu: psu.id,
                est_a,
                out_a: sent / MA_PER_A,
                gain_min: gmin.clamp(0.0, 1.0),
                limiting: psu.enabled && gmin < 1.0,
                est_w: est_a * psu.voltage_v,
            };
        }
        n
    }
}

/// Smoothing rate per frame: `dt / time` (`f32::MAX`, i.e. instant, when `time <= 0`).
#[inline]
fn rate(dt: f32, time_s: f32) -> f32 {
    if time_s > 0.0 {
        dt.max(0.0) / time_s
    } else {
        f32::MAX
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

/// Smoothing (04 §6.3): linear attack by `att` and linear release by `rel` per frame (`dt /
/// attack_s`, `dt / release_s`). `att = f32::MAX` is the instant attack of every limiting
/// gain (`g − f32::MAX` is below any target, so the result is exactly `t`); a finite `att`
/// is only used for the advisory gains of estimate-only PSUs (not a safety function).
#[inline]
#[must_use]
pub fn smooth(g: f32, t: f32, att: f32, rel: f32) -> f32 {
    if t < g {
        t.max(g - att)
    } else {
        t.min(g + rel)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn zone(id: u128, psu: u32, limit_ma: f32, policy: PolicyRt, mode: ZoneMode) -> ZoneRt {
        ZoneRt {
            id,
            psu,
            limit_ma,
            quiescent_ma: 10.0,
            policy,
            mode,
            fuses: 0..0,
        }
    }

    fn psu(limit_ma: f32, policy: PolicyRt, enabled: bool, zones: std::ops::Range<u32>) -> PsuRt {
        PsuRt {
            id: 77,
            voltage_v: 5.0,
            limit_ma,
            policy,
            enabled,
            zones,
        }
    }

    fn plan(zone_limit: f32, psu_limit: f32, policy: PolicyRt) -> PowerPlan {
        PowerPlan {
            zones: vec![zone(1, 0, zone_limit, policy, ZoneMode::Full)].into(),
            psus: vec![psu(psu_limit, policy, true, 0..1)].into(),
            psu_zones: vec![0].into(),
            global_cap_ma: None,
            release_s: 0.5,
            ..PowerPlan::default()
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
    fn attack_ms_is_ignored_where_the_limiter_limits() {
        let mut p = plan(f32::INFINITY, 1010.0, PolicyRt::Proportional);
        p.attack_s = 2.0;
        let mut st = LimiterState::new();
        st.adopt(&p);
        st.begin_sums()[0] = 2000 * 16;
        st.update(&p, 1.0 / 60.0);
        // Instant attack regardless of `attack_s` (P1 in the same frame).
        assert!((st.gains()[0] - 0.5).abs() < 1e-6, "{}", st.gains()[0]);
    }

    #[test]
    fn estimate_only_gains_are_advisory_and_attack_linearly() {
        let mut p = plan(f32::INFINITY, 1010.0, PolicyRt::Proportional);
        p.psus[0].enabled = false;
        p.zones[0].mode = ZoneMode::EstimateOnly;
        p.attack_s = 0.1;
        assert!(!p.limits() && p.estimates());
        let cells = p.src_cells(0, 0, NO_INDEX);
        assert_eq!(cells.sum, 0);
        assert_eq!(
            cells.zone_gain, NO_INDEX,
            "advisory gains are never applied"
        );
        let mut st = LimiterState::new();
        st.adopt(&p);
        st.begin_sums()[0] = 2000 * 16;
        // dt / attack = 1/6 per frame: 1 → 5/6 → 4/6 → 0.5 (the target) and stays.
        let mut want = 1.0f32;
        for _ in 0..5 {
            st.update(&p, 1.0 / 60.0);
            want = (want - 1.0 / 6.0).max(0.5);
            assert!(
                (st.gains()[0] - want).abs() < 1e-5,
                "{} vs {want}",
                st.gains()[0]
            );
        }
        assert_eq!(st.pixel_gain(cells), 1.0);
        let mut m = [PsuMeter::default(); 1];
        assert_eq!(st.meters(&p, &mut m), 1);
        assert!(!m[0].limiting, "an estimate-only PSU never limits");
        assert_eq!(m[0].est_a, m[0].out_a);
        assert!((m[0].est_a - 2.01).abs() < 1e-5, "{m:?}");
        assert!((m[0].gain_min - 0.5).abs() < 1e-5);
        assert!((m[0].est_w - 5.0 * 2.01).abs() < 1e-4);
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

    fn fuse(key: u16, zone: u32, class: u8, limit_ma: f32, applied: bool) -> FuseRt {
        FuseRt {
            key: (9, key),
            zone,
            class,
            limit_ma,
            quiescent_ma: 4.0,
            applied,
        }
    }

    #[test]
    fn port_fuse_limits_its_port_before_the_zone() {
        // One zone (limit 1000 mA) with two fused ports in class 0 and 3 and unfused pixels.
        let mut p = plan(1000.0, f32::INFINITY, PolicyRt::Proportional);
        p.zones[0].fuses = 0..2;
        p.fuses = vec![fuse(0, 0, 0, 304.0, true), fuse(1, 0, 3, 10_000.0, true)].into();
        p.zone_fuses = vec![0, 1].into();
        let mut st = LimiterState::new();
        st.adopt(&p);
        assert_eq!(st.cells(), 10);
        let s = st.begin_sums();
        s[0] = 100 * 16; // unfused pixels, class 0
        s[8] = 600 * 16; // fuse 0: 600 mA over a 304 mA fuse (4 mA quiescent)
        s[9] = 200 * 16; // fuse 1
        st.update(&p, 1.0 / 60.0);
        let g = st.gains();
        assert!((g[8] - 0.5).abs() < 1e-6, "fuse 0 gain {}", g[8]);
        assert_eq!(g[9], 1.0);
        // Zone after the fuse: 10 + 100 + 300 + 200 = 610 ≤ 1000, no zone limiting.
        assert_eq!(g[0], 1.0);
        let c0 = p.src_cells(0, 0, 0);
        assert_eq!((c0.sum, c0.zone_gain, c0.fuse_gain), (8, 0, 8));
        assert!((st.pixel_gain(c0) - 0.5).abs() < 1e-6);
        let unfused = p.src_cells(0, 3, NO_INDEX);
        assert_eq!((unfused.sum, unfused.fuse_gain), (3, NO_INDEX));
        // A fuse without a zone sums and limits on its own.
        let lone = PowerPlan {
            fuses: vec![fuse(0, NO_INDEX, 2, 100.0, true)].into(),
            ..PowerPlan::default()
        };
        assert!(lone.limits());
        let c = lone.src_cells(NO_INDEX, 2, 0);
        assert_eq!((c.sum, c.zone_gain, c.fuse_gain), (0, NO_INDEX, 0));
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
        // Fuses carry by key and move with the zone count.
        p.fuses = vec![fuse(4, 1, 0, 50.0, true)].into();
        st.adopt(&p);
        st.gains_mut()[2 * LIMIT_CLASSES] = 0.6;
        p.zones = vec![p.zones[1].clone()].into();
        p.fuses = vec![fuse(1, 0, 0, 50.0, true), fuse(4, 0, 0, 50.0, true)].into();
        st.adopt(&p);
        assert_eq!(st.gains()[0], 0.3);
        assert_eq!(st.gains()[LIMIT_CLASSES], 1.0, "new fuse");
        assert_eq!(st.gains()[LIMIT_CLASSES + 1], 0.6, "fuse carried by key");
    }

    /// A random power plan: `z` zones over two PSUs (one possibly estimate-only), each zone
    /// with up to two fused ports, plus a zoneless fuse; random limits and policies.
    #[derive(Clone, Debug)]
    struct Case {
        plan: PowerPlan,
        sums: Vec<u64>,
    }

    fn case() -> impl Strategy<Value = Case> {
        (
            1usize..5,
            prop::collection::vec((50.0f32..4000.0, any::<bool>()), 5),
            prop::collection::vec((0usize..3, 30.0f32..3000.0, 0u8..8), 0..6),
            (any::<bool>(), 0.0f32..1.0, any::<bool>(), 100.0f32..8000.0),
            prop::collection::vec(0u64..400_000, 64),
            (0.0f32..1.0, any::<bool>()),
        )
            .prop_map(
                |(nz, zl, fz, (prio, floor, est2, cap), raw, (attack, capped))| {
                    let policy = if prio {
                        PolicyRt::Priority { floor }
                    } else {
                        PolicyRt::Proportional
                    };
                    // Zones 0, 2, … on PSU 0 (limiting), 1, 3, … on PSU 1 (maybe estimate-only).
                    let mut zones: Vec<ZoneRt> = (0..nz)
                        .map(|z| {
                            let (lim, has) = zl[z];
                            let p = (z % 2) as u32;
                            let mode = if p == 1 && est2 {
                                ZoneMode::EstimateOnly
                            } else {
                                ZoneMode::Full
                            };
                            zone(
                                z as u128,
                                p,
                                if has { lim } else { f32::INFINITY },
                                policy,
                                mode,
                            )
                        })
                        .collect();
                    // Fuses: per zone index `zi % nz` (or zoneless when zi == 2 and nz < 3).
                    let mut fuses: Vec<FuseRt> = fz
                        .iter()
                        .enumerate()
                        .map(|(k, (zi, lim, class))| {
                            let zone = if *zi < nz { *zi as u32 } else { NO_INDEX };
                            let applied = zone == NO_INDEX
                                || zones[zone as usize].mode != ZoneMode::EstimateOnly;
                            fuse(k as u16, zone, *class, *lim, applied)
                        })
                        .collect();
                    fuses.sort_by_key(|f| f.key);
                    let mut zone_fuses = Vec::new();
                    for (z, zr) in zones.iter_mut().enumerate() {
                        let start = zone_fuses.len() as u32;
                        for (f, fr) in fuses.iter().enumerate() {
                            if fr.zone as usize == z {
                                zone_fuses.push(f as u32);
                            }
                        }
                        zr.fuses = start..zone_fuses.len() as u32;
                    }
                    let mut psu_zones = Vec::new();
                    let mut psus = Vec::new();
                    for p in 0..2u32 {
                        let start = psu_zones.len() as u32;
                        for (z, zr) in zones.iter().enumerate() {
                            if zr.psu == p {
                                psu_zones.push(z as u32);
                            }
                        }
                        let enabled = !(p == 1 && est2);
                        psus.push(psu(
                            zl[4].0 * 1.3,
                            policy,
                            enabled,
                            start..psu_zones.len() as u32,
                        ));
                    }
                    let plan = PowerPlan {
                        zones: zones.into(),
                        psus: psus.into(),
                        psu_zones: psu_zones.into(),
                        fuses: fuses.into(),
                        zone_fuses: zone_fuses.into(),
                        global_cap_ma: capped.then_some(cap),
                        attack_s: attack,
                        release_s: 0.5,
                    };
                    let sums = raw[..plan.cells()].to_vec();
                    Case { plan, sums }
                },
            )
    }

    /// Applied current per fuse, zone and PSU, and over the enabled PSUs (mA).
    fn applied(plan: &PowerPlan, st: &LimiterState) -> (Vec<f32>, Vec<f32>, Vec<f32>, f32) {
        let nz = plan.zones.len();
        let g = st.gains();
        let s = st.sums();
        let fbase = nz * LIMIT_CLASSES;
        let fuse_out: Vec<f32> = plan
            .fuses
            .iter()
            .enumerate()
            .map(|(f, fr)| {
                let cells = plan.src_cells(fr.zone, fr.class, f as u32);
                fr.quiescent_ma + st.pixel_gain(cells) * sum_ma(s[fbase + f])
            })
            .collect();
        let zone_out: Vec<f32> = plan
            .zones
            .iter()
            .enumerate()
            .map(|(z, zr)| {
                let mut tot = zr.quiescent_ma;
                for c in 0..LIMIT_CLASSES {
                    let cells = plan.src_cells(z as u32, c as u8, NO_INDEX);
                    tot += st.pixel_gain(cells) * sum_ma(s[z * LIMIT_CLASSES + c]);
                }
                for k in zr.fuses.clone() {
                    let f = plan.zone_fuses[k as usize] as usize;
                    let fr = &plan.fuses[f];
                    let cells = plan.src_cells(z as u32, fr.class, f as u32);
                    tot += st.pixel_gain(cells) * sum_ma(s[fbase + f]);
                }
                let _ = g;
                tot
            })
            .collect();
        let psu_out: Vec<f32> = plan
            .psus
            .iter()
            .map(|p| {
                p.zones
                    .clone()
                    .map(|k| zone_out[plan.psu_zones[k as usize] as usize])
                    .sum()
            })
            .collect();
        let global = plan
            .psus
            .iter()
            .zip(&psu_out)
            .filter(|(p, _)| p.enabled)
            .map(|(_, o)| *o)
            .sum();
        (fuse_out, zone_out, psu_out, global)
    }

    fn within(x: f32, limit: f32) -> bool {
        x <= limit * (1.0 + 1e-4) + 1e-2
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

        /// P1 per port fuse, zone, PSU and the global cap, over several frames of random
        /// content (instant attack, linear release; `attack_ms` set but ignored where the
        /// limiter limits), and P2 (every gain in [0, 1]; one gain per pixel, so channel
        /// ratios are preserved). Estimate-only PSUs are exempt from P1 (nothing is applied:
        /// their output equals the estimate) and their advisory gains approach the target at
        /// the attack rate.
        #[test]
        fn p1_p2_hold_for_ports_zones_psus_and_the_global_cap(
            cs in case(),
            frames in prop::collection::vec(prop::collection::vec(0u64..400_000, 64), 1..4),
        ) {
            let p = &cs.plan;
            let mut st = LimiterState::new();
            st.adopt(p);
            let dt = 1.0 / 40.0;
            let mut prev = st.gains().to_vec();
            for raw in std::iter::once(&cs.sums).chain(frames.iter()) {
                st.begin_sums().copy_from_slice(&raw[..p.cells()]);
                st.update(p, dt);
                let (fo, zo, po, global) = applied(p, &st);
                for (f, fr) in p.fuses.iter().enumerate() {
                    if fr.applied && fr.quiescent_ma <= fr.limit_ma {
                        prop_assert!(within(fo[f], fr.limit_ma), "fuse {f}: {} > {}", fo[f], fr.limit_ma);
                    }
                }
                for (z, zr) in p.zones.iter().enumerate() {
                    if zr.mode != ZoneMode::EstimateOnly && zr.quiescent_ma <= zr.limit_ma {
                        prop_assert!(within(zo[z], zr.limit_ma), "zone {z}: {} > {}", zo[z], zr.limit_ma);
                    }
                }
                let mut q_all = 0.0f32;
                for (k, pr) in p.psus.iter().enumerate() {
                    let q: f32 = pr.zones.clone().map(|i| p.zones[p.psu_zones[i as usize] as usize].quiescent_ma).sum();
                    if pr.enabled {
                        q_all += q;
                        if q <= pr.limit_ma {
                            prop_assert!(within(po[k], pr.limit_ma), "psu {k}: {} > {}", po[k], pr.limit_ma);
                        }
                    }
                }
                if let Some(cap) = p.global_cap_ma && q_all <= cap {
                    prop_assert!(within(global, cap), "global: {global} > {cap}");
                }
                let mut m = [PsuMeter::default(); 2];
                prop_assert_eq!(st.meters(p, &mut m), 2);
                for (k, pr) in p.psus.iter().enumerate() {
                    prop_assert!((m[k].out_a * 1000.0 - po[k]).abs() <= 1e-3 * po[k].max(1.0));
                    prop_assert!((0.0..=1.0).contains(&m[k].gain_min));
                    if !pr.enabled {
                        // Exempt from P1: nothing applied.
                        prop_assert!(!m[k].limiting);
                        prop_assert_eq!(m[k].est_a, m[k].out_a);
                    }
                }
                // P2 and the attack rate of the advisory gains.
                let att = if p.attack_s > 0.0 { dt / p.attack_s } else { f32::MAX };
                for (k, (g, g0)) in st.gains().iter().zip(&prev).enumerate() {
                    prop_assert!((0.0..=1.0).contains(g), "gain {k} = {g}");
                    let advisory = if k < p.zones.len() * LIMIT_CLASSES {
                        p.zones[k / LIMIT_CLASSES].mode == ZoneMode::EstimateOnly
                    } else {
                        !p.fuses[k - p.zones.len() * LIMIT_CLASSES].applied
                    };
                    if advisory {
                        prop_assert!(*g >= g0 - att - 1e-6, "advisory gain {k} fell faster than the attack");
                    }
                }
                prev = st.gains().to_vec();
            }
        }
    }
}
