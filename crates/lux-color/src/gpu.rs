//! GPU colour path records (04 §5.10): the WGSL source of pass A, the limiter and pass B
//! ([`COLOR_WGSL`]) and the word layouts of the records it reads. The host side (buffers,
//! pipelines, dispatch) lives with the GPU backend in `lux-engine`; this crate only defines
//! what the kernels mean, next to the CPU reference they mirror.
//!
//! All records are arrays of little-endian 32-bit words (floats as their bit patterns).

use lux_ic::{BitDepth, Emitter};
use lux_model::doc::output::GamutMode;

use crate::power::{NO_INDEX, PolicyRt, PowerPlan, SrcCells, ZoneMode};
use crate::program::{ColorProgram, EncodeRt, ExtractPlan};

/// WGSL of the colour kernels (entry points `pass_a`, `limiter`, `pass_b`).
pub const COLOR_WGSL: &str = include_str!("color.wgsl");

/// Workgroup size of `pass_a` and `pass_b` (pixels per workgroup) and of `limiter`.
pub const COLOR_WORKGROUP: u32 = 256;
/// Words per program record.
pub const PROGRAM_WORDS: usize = 36;
/// Wire slots a program record holds.
pub const MAX_SLOTS: usize = 16;
/// Words per segment record.
pub const SEGMENT_WORDS: usize = 12;
/// Words per zone record.
pub const ZONE_WORDS: usize = 8;
/// Words per PSU record.
pub const PSU_WORDS: usize = 8;
/// Words per port fuse record (stored after the zone records in the zone buffer).
pub const FUSE_WORDS: usize = 8;
/// Words of the `Params` uniform.
pub const PARAMS_WORDS: usize = 16;

/// Slot code of a constant byte `v` (`Fixed(v)`).
const FIXED_BASE: u32 = 256;
/// Slot code of an emitter the colour pass writes as 0 (rejected at compile time).
const ZERO_SLOT: u32 = 0xffff;

/// The program record of `prog`, or `None` when the GPU kernels cannot encode it (more than
/// [`MAX_SLOTS`] wire slots); the colour pass then stays on the CPU.
#[must_use]
pub fn program_words(prog: &ColorProgram) -> Option<[u32; PROGRAM_WORDS]> {
    let mut w = [0u32; PROGRAM_WORDS];
    for r in 0..3 {
        for c in 0..3 {
            w[r * 3 + c] = prog.m[r][c].to_bits();
        }
    }
    w[9] = prog.look_gamma.unwrap_or(0.0).to_bits();
    w[10] = u32::from(matches!(prog.gamut, GamutMode::Clip));
    let (kind, ex, amount) = match prog.extract {
        ExtractPlan::Rgb { white_rgb } => (0, white_rgb, 0.0),
        ExtractPlan::Greedy { w_vec, amount } => (1, w_vec, amount),
    };
    w[11] = kind;
    w[12] = ex[0].to_bits();
    w[13] = ex[1].to_bits();
    w[14] = ex[2].to_bits();
    w[15] = f32::to_bits(amount);
    let (enc, inv_g) = match prog.encode {
        EncodeRt::Identity => (0, 1.0f32),
        EncodeRt::Pow { inv_g } => (1, inv_g),
    };
    w[16] = enc;
    w[17] = inv_g.to_bits();
    w[18] = match prog.layout.depth {
        BitDepth::B8 => 1,
        BitDepth::B16 => 2,
    };
    if prog.layout.emitters.len() > MAX_SLOTS {
        return None;
    }
    w[19] = u32::try_from(prog.layout.emitters.len()).ok()?;
    for (j, e) in prog.layout.emitters.iter().enumerate() {
        w[20 + j] = match e {
            Emitter::R => 0,
            Emitter::G => 1,
            Emitter::B => 2,
            Emitter::W => 3,
            Emitter::Fixed(v) => FIXED_BASE + u32::from(*v),
            Emitter::Ww | Emitter::Cw | Emitter::A | Emitter::Uv | Emitter::Lime => ZERO_SLOT,
        };
    }
    Some(w)
}

/// One segment as the kernels see it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SegmentGpu {
    /// First master pixel.
    pub pix_start: u32,
    /// ±1.
    pub pix_step: i32,
    /// Pixels.
    pub count: u32,
    /// Arena byte offset of the first pixel.
    pub dst: u32,
    /// Bytes from one pixel to the next.
    pub stride: u32,
    /// Program record index.
    pub prog: u32,
    /// Live-parameter index (brightness, white amount).
    pub live: u32,
    /// First flattened index (prefix sum of `count`).
    pub flat: u32,
    /// Power cells of the segment's source ([`crate::power::SrcCells`]; [`SrcCells::NONE`]
    /// when the plan does not estimate).
    pub cells: SrcCells,
    /// Current per channel at duty 1 (mA).
    pub ma: f32,
}

impl SegmentGpu {
    /// The record words.
    #[must_use]
    pub fn words(&self) -> [u32; SEGMENT_WORDS] {
        [
            self.pix_start,
            self.pix_step.cast_unsigned(),
            self.count,
            self.dst,
            self.stride,
            self.prog,
            self.live,
            self.flat,
            self.cells.sum,
            self.cells.zone_gain,
            self.ma.to_bits(),
            self.cells.fuse_gain,
        ]
    }
}

fn policy_words(p: PolicyRt) -> (u32, u32) {
    match p {
        PolicyRt::Proportional => (0, 0.0f32.to_bits()),
        PolicyRt::Priority { floor } => (1, floor.to_bits()),
    }
}

/// Power records of `plan`: the zone buffer (`zones · ZONE_WORDS` zone records, then
/// `fuses · FUSE_WORDS` port fuse records), the PSU records (`psus · PSU_WORDS`) and the
/// index lists (the PSU zone lists, then the zone fuse lists; a zone record's fuse range
/// indexes this buffer directly).
///
/// Zone record: psu, limit, quiescent, mode (0 estimate-only, 1 zone-only, 2 full), policy,
/// floor, first fuse list entry, fuse count. PSU record: first zone list entry, zone count,
/// limit, policy, floor, enabled. Fuse record: zone, class, limit, quiescent, applied.
/// Infinite limits are stored as `f32::MAX` (no comparison with infinity on the GPU).
#[must_use]
pub fn power_words(plan: &PowerPlan) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    let finite = |x: f32| if x.is_finite() { x } else { f32::MAX };
    let fuse_list = u32::try_from(plan.psu_zones.len()).unwrap_or(NO_INDEX);
    let mut zones =
        Vec::with_capacity(plan.zones.len() * ZONE_WORDS + plan.fuses.len() * FUSE_WORDS);
    for z in &plan.zones {
        let (policy, floor) = policy_words(z.policy);
        zones.extend([
            z.psu,
            finite(z.limit_ma).to_bits(),
            z.quiescent_ma.to_bits(),
            match z.mode {
                ZoneMode::EstimateOnly => 0,
                ZoneMode::ZoneOnly => 1,
                ZoneMode::Full => 2,
            },
            policy,
            floor,
            fuse_list.saturating_add(z.fuses.start),
            z.fuses.end.saturating_sub(z.fuses.start),
        ]);
    }
    for f in &plan.fuses {
        zones.extend([
            f.zone,
            u32::from(f.class),
            finite(f.limit_ma).to_bits(),
            f.quiescent_ma.to_bits(),
            u32::from(f.applied),
            0,
            0,
            0,
        ]);
    }
    let mut psus = Vec::with_capacity(plan.psus.len() * PSU_WORDS);
    for p in &plan.psus {
        let (policy, floor) = policy_words(p.policy);
        psus.extend([
            p.zones.start,
            p.zones.end.saturating_sub(p.zones.start),
            finite(p.limit_ma).to_bits(),
            policy,
            floor,
            u32::from(p.enabled),
            0,
            0,
        ]);
    }
    let mut lists = plan.psu_zones.to_vec();
    lists.extend_from_slice(&plan.zone_fuses);
    (zones, psus, lists)
}

/// The `Params` uniform.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct ColorParams {
    /// Flattened segment pixels.
    pub n_flat: u32,
    /// Master frame length.
    pub n_pixels: u32,
    /// Segment records.
    pub n_segs: u32,
    /// Zones.
    pub n_zones: u32,
    /// PSUs.
    pub n_psus: u32,
    /// Port fuses.
    pub n_fuses: u32,
    /// Workgroups per row of the 2-D pass dispatch.
    pub groups_x: u32,
    /// The plan limits power (pass B applies gains).
    pub limit: bool,
    /// Global cap in mA.
    pub cap_ma: Option<f32>,
    /// Frame interval (s).
    pub dt: f32,
    /// Attack time of estimate-only gains (s).
    pub attack_s: f32,
    /// Release time (s).
    pub release_s: f32,
}

impl ColorParams {
    /// The uniform words.
    #[must_use]
    pub fn words(&self) -> [u32; PARAMS_WORDS] {
        [
            self.n_flat,
            self.n_pixels,
            self.n_segs,
            self.n_zones,
            self.n_psus,
            self.groups_x,
            u32::from(self.limit),
            u32::from(self.cap_ma.is_some()),
            self.dt.to_bits(),
            self.release_s.to_bits(),
            self.cap_ma.unwrap_or(0.0).to_bits(),
            self.n_fuses,
            self.attack_s.to_bits(),
            0,
            0,
            0,
        ]
    }
}

/// "No zone" in a segment record.
pub const NO_ZONE: u32 = NO_INDEX;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgsl_parses_and_validates() {
        let module = naga::front::wgsl::parse_str(COLOR_WGSL).expect("parse");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("validate");
        for ep in ["pass_a", "limiter", "pass_b"] {
            assert!(module.entry_points.iter().any(|e| e.name == ep), "{ep}");
        }
    }

    #[test]
    fn layout_constants_match_the_wgsl() {
        for (name, v) in [
            ("PROG_WORDS", PROGRAM_WORDS),
            ("SEG_WORDS", SEGMENT_WORDS),
            ("ZONE_WORDS", ZONE_WORDS),
            ("PSU_WORDS", PSU_WORDS),
            ("FUSE_WORDS", FUSE_WORDS),
        ] {
            assert!(
                COLOR_WGSL.contains(&format!("const {name}: u32 = {v}u;")),
                "{name}"
            );
        }
        assert_eq!(20 + MAX_SLOTS, PROGRAM_WORDS);
    }
}
