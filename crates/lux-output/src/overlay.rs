//! Output-side overlays and safety helpers (04 §10.5, §10.8, §11.3; 01 §16.1), M1.
//!
//! Everything here runs on the Output thread without allocating once constructed:
//!
//! | Item | What | Spec |
//! |---|---|---|
//! | [`StallFader`] | executes 01's Render stall policy (`hold` / `fade_to_black` / `blackout`) by writing `stall_dim` | 01 §16.1, 04 §10.5 |
//! | [`DimClasses`], [`DimLut`] | the emergency dim (`master_dim · stall_dim`) as a per-encode-curve-class byte LUT applied at send time | 04 §10.5 |
//! | [`IdentifyTable`] | emergency identify: a whole-device or whole-port blink at `identify_max`, independent of Render | 04 §10.8 |
//! | [`OutputCmd`] | Control → Output commands besides `InstallPlan` (identify, frame-bus replacement after a Render restart) | 01 §9 C14 |
//! | [`AdaptiveOffset`], [`OffsetEstimator`] | the adaptive FrameLocked send offset (`p99(render) + 1 ms`, slewed, clamped) | 01 §4.5 |
//!
//! The dim LUT is applied to a scratch copy of each packet body, never in place: the latch
//! keeps the undimmed bytes, so a held (frozen or stalled) frame never compounds the dim.

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use lux_color::EncodeRt;
use lux_core::id::ControllerId;
use lux_core::rt::overrides::OverrideSnapshot;
use lux_core::time::MonoNs;

use crate::frame::FrameBusReader;
use crate::plan::{DevicePlan, OutputPlan, PortOrigin};

/// Encode-curve classes per plan (04 §10.5: ≤ 8 × 256 LUT entries).
pub const MAX_CURVE_CLASSES: usize = 8;

/// Identify overlays active at once (one per controller).
pub const MAX_IDENTIFY: usize = 16;

/// Largest packet body the send-time overlay can transform (one Ethernet MTU of UDP
/// payload). Longer bodies are sent as black while an overlay is active (safe side).
pub const FX_SCRATCH_BYTES: usize = 1472;

/// Default brightness of identify patterns (`SafetyCaps.identify_max`, 04 §6): 1.0, full
/// brightness (the user does not want brightness caps; the setting stays adjustable in
/// `[0, 1]`). Same constant as the document default.
pub const DEFAULT_IDENTIFY_MAX: f32 = lux_model::doc::output::DEFAULT_IDENTIFY_MAX;

/// Identify blink rate (on/off cycles per second).
pub const IDENTIFY_BLINK_HZ: u64 = 2;

/// Executes 01 §16.1's Render stall policy on Output (`StallFader`, 04 §10.1).
///
/// The Supervisor publishes "Render stalled since t" and the policy through
/// [`lux_core::rt::OutputOverrides`]; the fader turns them into `stall_dim` with data Output
/// already has, so it works while Render is dead. Recovery snaps back to full level.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StallFader {
    dim: f32,
}

impl Default for StallFader {
    fn default() -> Self {
        Self::new()
    }
}

impl StallFader {
    /// Fader at full level.
    #[must_use]
    pub const fn new() -> Self {
        Self { dim: 1.0 }
    }

    /// The stall dim for `now` under `ovr` (1.0 while Render runs).
    #[must_use]
    pub fn update(&mut self, ovr: &OverrideSnapshot, now: MonoNs) -> f32 {
        self.dim = ovr.render_stalled_since.map_or(1.0, |since| {
            ovr.stall_policy.dim_after(now.0.saturating_sub(since.0))
        });
        self.dim
    }

    /// Last computed value.
    #[must_use]
    pub const fn dim(&self) -> f32 {
        self.dim
    }
}

/// Encode-curve class of every device of a plan (04 §10.5 `enc_curve_class`).
///
/// A class is the exponent `1/γ` of the receiver encode curve (1 for linear). For a byte
/// `c = 255 · duty^(1/γ)`, dimming the duty by `s` gives `c · s^(1/γ)`, so one 256-entry LUT
/// per class implements `encode(decode(c) · s)` exactly (up to rounding). A device whose
/// segments use several curves gets the class covering most of its bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DimClasses {
    exponents: [f32; MAX_CURVE_CLASSES],
    len: u8,
    device: Box<[u8]>,
}

fn exponent_of(e: &EncodeRt) -> f32 {
    match e {
        EncodeRt::Identity => 1.0,
        EncodeRt::Pow { inv_g } if inv_g.is_finite() && *inv_g > 0.0 => *inv_g,
        EncodeRt::Pow { .. } => 1.0,
    }
}

impl DimClasses {
    /// Classes of `plan` (non-RT: allocates the per-device table).
    #[must_use]
    pub fn for_plan(plan: &OutputPlan) -> Self {
        let mut out = Self {
            exponents: [1.0; MAX_CURVE_CLASSES],
            len: 1,
            device: vec![0; plan.devices.len()].into_boxed_slice(),
        };
        // Bytes per (device, class).
        let mut votes: Vec<[u64; MAX_CURVE_CLASSES]> =
            vec![[0; MAX_CURVE_CLASSES]; plan.devices.len()];
        let mut first = true;
        for seg in plan.segments.iter() {
            let Some(prog) = plan.color_programs.get(usize::from(seg.color)) else {
                continue;
            };
            let x = exponent_of(&prog.encode);
            let class = if first {
                first = false;
                out.exponents[0] = x;
                0
            } else {
                out.class_for(x)
            };
            if let Some(v) = votes.get_mut(usize::from(seg.device)) {
                v[usize::from(class)] += u64::from(seg.count) * u64::from(seg.dst_stride);
            }
        }
        for (d, v) in out.device.iter_mut().zip(&votes) {
            let mut best = 0usize;
            for (i, n) in v.iter().enumerate() {
                if *n > v[best] {
                    best = i;
                }
            }
            *d = u8::try_from(best).unwrap_or(0);
        }
        out
    }

    /// Class of exponent `x`: an existing class within 1e-4, a new one while there is room,
    /// else the nearest existing one.
    fn class_for(&mut self, x: f32) -> u8 {
        let n = usize::from(self.len);
        if let Some(i) = self.exponents[..n]
            .iter()
            .position(|e| (e - x).abs() <= 1e-4)
        {
            return u8::try_from(i).unwrap_or(0);
        }
        if n < MAX_CURVE_CLASSES {
            self.exponents[n] = x;
            self.len += 1;
            return self.len - 1;
        }
        let mut best = 0usize;
        for (i, e) in self.exponents.iter().enumerate() {
            if (e - x).abs() < (self.exponents[best] - x).abs() {
                best = i;
            }
        }
        u8::try_from(best).unwrap_or(0)
    }

    /// Number of classes in use (≥ 1).
    #[must_use]
    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    /// Never empty (class 0 is linear when the plan has no segments).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Class of device `dev` (0 for unknown devices).
    #[must_use]
    pub fn class_of(&self, dev: usize) -> u8 {
        self.device.get(dev).copied().unwrap_or(0)
    }

    /// Exponent `1/γ` of `class`.
    #[must_use]
    pub fn exponent(&self, class: u8) -> f32 {
        self.exponents
            .get(usize::from(class))
            .copied()
            .unwrap_or(1.0)
    }
}

/// The emergency dim as byte LUTs, one per encode-curve class (04 §10.5). Rebuilt only when
/// the scale or the class set changes (≤ 8 × 256 multiplications; no allocation).
#[derive(Clone, Debug)]
pub struct DimLut {
    lut: [[u8; 256]; MAX_CURVE_CLASSES],
    scale: f32,
    exponents: [f32; MAX_CURVE_CLASSES],
    len: u8,
}

impl Default for DimLut {
    fn default() -> Self {
        Self::new()
    }
}

const IDENTITY_LUT: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = i as u8;
        i += 1;
    }
    t
};

impl DimLut {
    /// Identity tables (scale 1).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lut: [IDENTITY_LUT; MAX_CURVE_CLASSES],
            scale: 1.0,
            exponents: [1.0; MAX_CURVE_CLASSES],
            len: 0,
        }
    }

    /// Brings the tables to `scale` (clamped to 0..1) for `classes`. Returns true if they were
    /// rebuilt. RT-safe.
    pub fn update(&mut self, classes: &DimClasses, scale: f32) -> bool {
        let scale = if scale.is_nan() {
            0.0
        } else {
            scale.clamp(0.0, 1.0)
        };
        // Exact comparisons on purpose: any change of the inputs rebuilds the tables.
        #[allow(clippy::float_cmp)]
        let same = self.len == classes.len
            && self.scale.to_bits() == scale.to_bits()
            && self.exponents == classes.exponents;
        if same {
            return false;
        }
        self.scale = scale;
        self.exponents = classes.exponents;
        self.len = classes.len;
        for (table, x) in self.lut.iter_mut().zip(classes.exponents) {
            let k = scale.powf(x);
            for (c, out) in table.iter_mut().enumerate() {
                // `c ≤ 255` and `k ∈ [0, 1]`, so the product is in [0, 255].
                #[allow(clippy::cast_precision_loss)]
                let v = c as f32 * k + 0.5;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let v = v.clamp(0.0, 255.0) as u8;
                *out = v;
            }
        }
        true
    }

    /// Current scale.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// True when the tables are the identity (scale 1).
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.scale >= 1.0
    }

    /// LUT of `class`.
    #[must_use]
    pub fn table(&self, class: u8) -> &[u8; 256] {
        self.lut.get(usize::from(class)).unwrap_or(&IDENTITY_LUT)
    }
}

/// One active identify overlay.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IdentifyEntry {
    /// Controller.
    pub controller: ControllerId,
    /// Physical port number, or the whole device.
    pub port: Option<u16>,
    /// When the overlay started (blink phase reference).
    pub since: MonoNs,
}

impl IdentifyEntry {
    /// True during the "on" half of the blink at `now`.
    #[must_use]
    pub fn lit(&self, now: MonoNs) -> bool {
        let half_period = 500_000_000 / IDENTIFY_BLINK_HZ;
        (now.0.saturating_sub(self.since.0) / half_period).is_multiple_of(2)
    }
}

/// Fixed-capacity table of identify overlays keyed by controller (survives plan hot-swaps).
#[derive(Clone, Debug, Default)]
pub struct IdentifyTable {
    entries: [Option<IdentifyEntry>; MAX_IDENTIFY],
}

impl IdentifyTable {
    /// Starts (`on`) or stops identifying `controller`. Returns false if the table is full.
    pub fn set(
        &mut self,
        controller: ControllerId,
        port: Option<u16>,
        on: bool,
        now: MonoNs,
    ) -> bool {
        let existing = self
            .entries
            .iter_mut()
            .find(|e| e.is_some_and(|e| e.controller == controller));
        if !on {
            if let Some(e) = existing {
                *e = None;
            }
            return true;
        }
        let entry = IdentifyEntry {
            controller,
            port,
            since: now,
        };
        if let Some(e) = existing {
            *e = Some(entry);
            return true;
        }
        match self.entries.iter_mut().find(|e| e.is_none()) {
            Some(slot) => {
                *slot = Some(entry);
                true
            }
            None => false,
        }
    }

    /// Stops every overlay.
    pub fn clear(&mut self) {
        self.entries = [None; MAX_IDENTIFY];
    }

    /// The overlay of `controller`, if any.
    #[must_use]
    pub fn get(&self, controller: ControllerId) -> Option<IdentifyEntry> {
        self.entries
            .iter()
            .flatten()
            .find(|e| e.controller == controller)
            .copied()
    }

    /// Number of active overlays.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.iter().flatten().count()
    }

    /// No overlay active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(Option::is_none)
    }
}

/// Byte range (relative to the device payload) covered by physical port `port` of `d`: the
/// compiled hull `PortPlan::bytes` when the port has bytes, else from its node 0 to the next
/// port's node 0 (or the end of the payload). `None` if the port is
/// unknown or its origin cannot be placed in the payload.
#[must_use]
pub fn port_byte_range(d: &DevicePlan, port: u16) -> Option<Range<u32>> {
    let start_of = |o: &PortOrigin| -> Option<u32> {
        match *o {
            PortOrigin::Bytes { offset } => Some(offset),
            PortOrigin::Universe { universe, ch, .. } => d
                .packets
                .iter()
                .find(|p| u32::from(p.universe) == universe)
                .map(|p| p.payload.start.saturating_add(ch)),
        }
    };
    let len = d.payload.end.saturating_sub(d.payload.start);
    let pp = d.ports.iter().find(|p| p.index == port)?;
    if pp.bytes.start < pp.bytes.end {
        // The compiled hull follows pins and split (09 C.2).
        return Some(pp.bytes.start.min(len)..pp.bytes.end.min(len));
    }
    let start = start_of(&pp.origin)?.min(len);
    let end = d
        .ports
        .iter()
        .filter_map(|p| start_of(&p.origin))
        .filter(|&s| s > start)
        .min()
        .unwrap_or(len)
        .min(len);
    Some(start..end)
}

/// Control → Output commands (01 §9 C14) other than plan installation, which keeps its own
/// ring. Applied by `OutputScheduler::apply_cmd` at the top of each Output wake.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutputCmd {
    /// Emergency identify (04 §10.8): blink a whole device, or one physical port, at
    /// `identify_max`. Works while Render is stalled.
    Identify {
        /// Controller.
        controller: ControllerId,
        /// Physical port number (`None` = whole device).
        port: Option<u16>,
        /// Start or stop.
        on: bool,
    },
    /// Stop every identify overlay (blackout/panic duty).
    IdentifyClearAll,
    /// Brightness of identify overlays (`SafetyCaps.identify_max`, 0..1).
    SetIdentifyMax(f32),
    /// Read frames from a new frame bus from now on (a Render thread was replaced after a
    /// hang, 01 §16.4). The previous reader comes back as [`OutputCmdReturn::Bus`].
    ReplaceBus(Box<FrameBusReader>),
}

/// Things Output hands back to Control for dropping off the RT thread.
#[derive(Debug)]
#[non_exhaustive]
pub enum OutputCmdReturn {
    /// The frame-bus reader replaced by [`OutputCmd::ReplaceBus`].
    Bus(Box<FrameBusReader>),
}

/// The adaptive FrameLocked offset (01 §4.5), shared Control → Output as one atomic. Output
/// reads it for every `FrameLocked { Adaptive }` device schedule.
#[derive(Debug)]
pub struct AdaptiveOffset {
    ns: AtomicU64,
}

impl Default for AdaptiveOffset {
    fn default() -> Self {
        Self::new(OffsetEstimator::MIN_NS)
    }
}

impl AdaptiveOffset {
    /// Starts at `ns`.
    #[must_use]
    pub const fn new(ns: u64) -> Self {
        Self {
            ns: AtomicU64::new(ns),
        }
    }

    /// Current offset in ns (RT-safe).
    #[must_use]
    pub fn get(&self) -> u64 {
        self.ns.load(Ordering::Relaxed)
    }

    /// Publishes a new offset (Control).
    pub fn set(&self, ns: u64) {
        self.ns.store(ns, Ordering::Relaxed);
    }
}

/// Control-side estimator of the adaptive offset: `p99(render_time) + 1 ms`, recomputed every
/// 2 s, slewed by at most 0.5 ms per update, clamped to `[1 ms, P]` (01 §4.5).
#[derive(Clone, Debug)]
pub struct OffsetEstimator {
    samples: Vec<u32>,
    filled: usize,
    next: usize,
    last_update: Option<MonoNs>,
    current_ns: u64,
}

impl OffsetEstimator {
    /// Lower clamp.
    pub const MIN_NS: u64 = 1_000_000;
    /// Margin over the render p99.
    pub const MARGIN_NS: u64 = 1_000_000;
    /// Maximum change per update.
    pub const SLEW_NS: u64 = 500_000;
    /// Update interval.
    pub const INTERVAL_NS: u64 = 2_000_000_000;
    /// Render-time samples kept (a few seconds at common rates).
    pub const WINDOW: usize = 512;

    /// New estimator starting at the lower clamp.
    #[must_use]
    pub fn new() -> Self {
        Self {
            samples: vec![0; Self::WINDOW],
            filled: 0,
            next: 0,
            last_update: None,
            current_ns: Self::MIN_NS,
        }
    }

    /// Records one render time (ns).
    pub fn record(&mut self, render_ns: u32) {
        if let Some(s) = self.samples.get_mut(self.next) {
            *s = render_ns;
        }
        self.next = (self.next + 1) % Self::WINDOW;
        self.filled = (self.filled + 1).min(Self::WINDOW);
    }

    /// Current offset.
    #[must_use]
    pub const fn current_ns(&self) -> u64 {
        self.current_ns
    }

    /// Recomputes the offset if the update interval has passed; returns the new value when it
    /// changed. `period_ns` is the render period `P`.
    pub fn maybe_update(&mut self, now: MonoNs, period_ns: u64) -> Option<u64> {
        if let Some(t) = self.last_update
            && now.0.saturating_sub(t.0) < Self::INTERVAL_NS
        {
            return None;
        }
        self.last_update = Some(now);
        if self.filled == 0 {
            return None;
        }
        let mut sorted: Vec<u32> = self.samples[..self.filled].to_vec();
        sorted.sort_unstable();
        let idx = (sorted.len() * 99).div_ceil(100).saturating_sub(1);
        let p99 = u64::from(sorted.get(idx).copied().unwrap_or(0));
        let hi = period_ns.max(Self::MIN_NS);
        let target = (p99 + Self::MARGIN_NS).clamp(Self::MIN_NS, hi);
        let next = if target > self.current_ns {
            self.current_ns + (target - self.current_ns).min(Self::SLEW_NS)
        } else {
            self.current_ns - (self.current_ns - target).min(Self::SLEW_NS)
        }
        .clamp(Self::MIN_NS, hi);
        if next == self.current_ns {
            return None;
        }
        self.current_ns = next;
        Some(next)
    }
}

impl Default for OffsetEstimator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use lux_core::rt::{OutputOverrides, StallPolicyRt};

    use super::*;

    #[test]
    fn stall_fader_follows_policy() {
        let o = OutputOverrides::new(true);
        let mut f = StallFader::new();
        assert_eq!(f.update(&o.load(), MonoNs(10)), 1.0);
        o.set_stall_policy(StallPolicyRt::FadeToBlack {
            after_ms: 100,
            fade_ms: 100,
        });
        o.set_render_stalled(Some(MonoNs(1_000_000_000)));
        let ms = 1_000_000;
        assert_eq!(f.update(&o.load(), MonoNs(1_000_000_000 + 50 * ms)), 1.0);
        let mid = f.update(&o.load(), MonoNs(1_000_000_000 + 150 * ms));
        assert!((mid - 0.5).abs() < 1e-6, "{mid}");
        assert_eq!(f.update(&o.load(), MonoNs(1_000_000_000 + 300 * ms)), 0.0);
        o.set_render_stalled(None);
        assert_eq!(f.update(&o.load(), MonoNs(2_000_000_000)), 1.0);
        o.set_stall_policy(StallPolicyRt::Blackout);
        o.set_render_stalled(Some(MonoNs(5)));
        assert_eq!(f.update(&o.load(), MonoNs(5)), 0.0);
        o.set_stall_policy(StallPolicyRt::Hold);
        assert_eq!(f.update(&o.load(), MonoNs(u64::MAX)), 1.0);
    }

    fn classes(exps: &[f32]) -> DimClasses {
        let mut c = DimClasses {
            exponents: [1.0; MAX_CURVE_CLASSES],
            len: 1,
            device: Box::new([]),
        };
        if let Some(&x) = exps.first() {
            c.exponents[0] = x;
        }
        for &x in exps.iter().skip(1) {
            let _ = c.class_for(x);
        }
        c
    }

    #[test]
    fn dim_lut_matches_closed_form() {
        let c = classes(&[1.0, 1.0 / 2.2]);
        assert_eq!(c.len(), 2);
        let mut lut = DimLut::new();
        assert!(lut.update(&c, 1.0));
        assert!(!lut.update(&c, 1.0), "unchanged inputs do not rebuild");
        assert!(lut.is_identity());
        assert_eq!(lut.table(0)[200], 200);
        assert!(lut.update(&c, 0.5));
        assert_eq!(lut.table(0)[200], 100);
        // Gamma class: encode(decode(c)·s) with code = duty^(1/2.2).
        let c200 = 200.0f32 / 255.0;
        let duty = c200.powf(2.2) * 0.5;
        let want = (duty.powf(1.0 / 2.2) * 255.0).round() as u8;
        let got = lut.table(1)[200];
        assert!(want.abs_diff(got) <= 1, "want {want} got {got}");
        assert!(lut.update(&c, 0.0));
        assert!(lut.table(0).iter().all(|&v| v == 0));
        assert!(lut.table(1).iter().all(|&v| v == 0));
        assert!(!lut.update(&c, f32::NAN), "NaN is treated as 0 (unchanged)");
        assert_eq!(lut.scale(), 0.0);
        // Out-of-range classes fall back to identity.
        assert_eq!(lut.table(200)[7], 7);
    }

    #[test]
    fn dim_classes_cap_at_eight() {
        let exps: Vec<f32> = (0..12).map(|i| 0.3 + 0.05 * i as f32).collect();
        let mut c = classes(&exps);
        assert_eq!(c.len(), MAX_CURVE_CLASSES);
        let near = c.class_for(0.3 + 0.05 * 11.0 + 0.001);
        assert!(usize::from(near) < MAX_CURVE_CLASSES);
        assert!(!c.is_empty());
        assert_eq!(c.class_of(99), 0);
        assert_eq!(c.exponent(99), 1.0);
    }

    #[test]
    fn identify_table_capacity_and_blink() {
        let mut t = IdentifyTable::default();
        assert!(t.is_empty());
        let ids: Vec<ControllerId> = (0..=MAX_IDENTIFY as u128)
            .map(|i| ControllerId::from_u128(i + 1))
            .collect();
        for id in &ids[..MAX_IDENTIFY] {
            assert!(t.set(*id, None, true, MonoNs(0)));
        }
        assert!(!t.set(ids[MAX_IDENTIFY], None, true, MonoNs(0)), "full");
        assert!(t.set(ids[0], Some(2), true, MonoNs(7)), "restart in place");
        assert_eq!(t.get(ids[0]).map(|e| e.port), Some(Some(2)));
        assert!(t.set(ids[1], None, false, MonoNs(0)));
        assert_eq!(t.len(), MAX_IDENTIFY - 1);
        assert!(t.get(ids[1]).is_none());
        let e = IdentifyEntry {
            controller: ids[0],
            port: None,
            since: MonoNs(0),
        };
        assert!(e.lit(MonoNs(0)));
        assert!(e.lit(MonoNs(249_000_000)));
        assert!(!e.lit(MonoNs(251_000_000)));
        assert!(e.lit(MonoNs(501_000_000)));
        t.clear();
        assert!(t.is_empty());
    }

    #[test]
    fn offset_estimator_slews_and_clamps() {
        let mut e = OffsetEstimator::new();
        let p = 16_666_667;
        assert_eq!(e.maybe_update(MonoNs(0), p), None, "no samples yet");
        for _ in 0..100 {
            e.record(5_000_000);
        }
        // Interval not elapsed since the first (empty) update.
        assert_eq!(e.maybe_update(MonoNs(1), p), None);
        let s = OffsetEstimator::INTERVAL_NS;
        assert_eq!(e.maybe_update(MonoNs(s), p), Some(1_500_000));
        assert_eq!(e.maybe_update(MonoNs(2 * s), p), Some(2_000_000));
        let mut t = 3;
        while e.current_ns() < 6_000_000 {
            assert!(e.maybe_update(MonoNs(t * s), p).is_some());
            t += 1;
        }
        assert_eq!(e.current_ns(), 6_000_000, "p99 + 1 ms");
        assert_eq!(e.maybe_update(MonoNs(t * s), p), None, "settled");
        // Huge render times clamp at the period.
        for _ in 0..OffsetEstimator::WINDOW {
            e.record(u32::MAX);
        }
        for k in 0..100 {
            let _ = e.maybe_update(MonoNs((t + 1 + k) * s), p);
        }
        assert_eq!(e.current_ns(), p);
        let shared = AdaptiveOffset::default();
        assert_eq!(shared.get(), OffsetEstimator::MIN_NS);
        shared.set(e.current_ns());
        assert_eq!(shared.get(), p);
    }
}
