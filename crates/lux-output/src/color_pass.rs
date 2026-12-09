//! Colour pass orchestration (Render thread, 04 §5.10–§5.11, §6): runs `lux-color` kernels over
//! every plan segment into the frame's encoded arena. RT-safe: no allocation, no locks, no
//! panics.
//!
//! When the plan estimates power ([`lux_color::PowerPlan::estimates`]: it has injection zones
//! or port fuses) the pass runs in two halves: **pass A** computes every estimated pixel's
//! duties (stages 1–7) and adds its fixed-point current to its sum cell (zone and class, or
//! port fuse); the **limiter** turns the sums into gains (04 §6.3) and the meters read both
//! (04 §6.5); **pass B** recomputes the duties (deterministic, so identical to pass A's),
//! applies the segment's applied gains (stage 9, when the plan limits) and encodes. Without
//! zones or fuses it is the single encode pass. This is the reference of the GPU colour path
//! (`lux-engine::gpu_color`).

use lux_color::power::pixel_units;
use lux_color::{LimiterState, LinearPlanes, SegmentLive, encode_segment_live, pixel_duties_live};
use lux_core::rt::SlotState;

use crate::frame::EncodedBuffers;
use crate::plan::{BrightnessRt, OutputPlan, Segment};

/// Resolved brightness of a segment: `fixed · slots[controller].resolved · slots[port].resolved`
/// (stage 1, errata E8). Missing slots count as 1; the product is clamped to `[0, 1]`.
#[inline]
#[must_use]
pub fn resolve_brightness(b: &BrightnessRt, slots: &[SlotState]) -> f32 {
    let get = |s: Option<lux_core::rt::SlotId>| {
        s.and_then(|id| slots.get(id.index()))
            .map_or(1.0, |st| st.resolved[0])
    };
    let v = b.fixed * get(b.controller) * get(b.port);
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Live extraction amount of a segment (`/outputs/{controllerId}/white_amount`), if the plan
/// attached one; non-finite values read as 0, the result is clamped to `[0, 1]`.
#[inline]
#[must_use]
pub fn resolve_white(b: &BrightnessRt, slots: &[SlotState]) -> Option<f32> {
    let v = slots.get(b.white?.index())?.resolved[0];
    Some(if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    })
}

/// Live parameters of a segment without the power gain.
#[inline]
#[must_use]
pub fn segment_live(plan: &OutputPlan, seg: &Segment, slots: &[SlotState]) -> SegmentLive {
    plan.brightness
        .get(usize::from(seg.bright))
        .map_or(SegmentLive::brightness(1.0), |b| SegmentLive {
            brightness: resolve_brightness(b, slots),
            white_amount: resolve_white(b, slots),
            gain: 1.0,
        })
}

/// The arena byte range of a segment (`count − 1` strides plus one pixel; `None` on
/// overflow). A segment whose arena range does not fit is skipped.
#[inline]
#[must_use]
pub fn segment_bytes(seg: &Segment, bytes_per_px: u8) -> Option<std::ops::Range<usize>> {
    let start = seg.dst as usize;
    let len = (seg.count as usize)
        .saturating_sub(1)
        .saturating_mul(usize::from(seg.dst_stride))
        .saturating_add(usize::from(bytes_per_px));
    Some(start..start.checked_add(len)?)
}

/// True if the segment's pixels are encoded (a zero-sized layout or a stride smaller than a
/// pixel writes nothing, 04 §5.10 kernel contract).
#[inline]
#[must_use]
pub fn segment_writes(seg: &Segment, bytes_per_px: u8) -> bool {
    bytes_per_px > 0 && seg.dst_stride >= u16::from(bytes_per_px) && seg.count > 0
}

/// Render-side colour state carried from frame to frame: the power limiter's smoothed gains
/// (04 §6.3, carried across epochs by zone id) and its scratch. Preallocated; one per Render.
#[derive(Clone, Debug, Default)]
pub struct ColorState {
    /// The limiter.
    pub limiter: LimiterState,
}

impl ColorState {
    /// Preallocated state (allocates; build off the RT thread).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Encodes the master frame into `out` for `plan` (see [`run_color_pass_with`]) with a
/// throw-away limiter state: power limiting attacks instantly but cannot release smoothly.
/// Allocates the state when the plan estimates power; RT code uses [`run_color_pass_with`].
pub fn run_color_pass(
    plan: &OutputPlan,
    planes: LinearPlanes<'_>,
    slots: &[SlotState],
    out: &mut EncodedBuffers,
) {
    if plan.power.estimates() {
        let mut state = ColorState::new();
        run_color_pass_with(plan, planes, slots, &mut state, 0.0, out);
    } else {
        encode_all(plan, planes, slots, None, out);
    }
}

/// Encodes the master frame into `out` for `plan`. Brightness per segment is
/// `fixed · slots[controller].resolved · slots[port].resolved`; when the plan estimates power,
/// pass A and the limiter (smoothing over `dt` seconds) run first and pass B applies the
/// gains of the limits that apply. Gaps keep the black template written when the arena was installed. Marks devices
/// written and stamps `out.plan_epoch = plan.epoch`.
///
/// If the arena is smaller than `plan.arena_bytes` (replacement buffers not installed yet),
/// segments that do not fit are skipped and their devices are not marked written.
pub fn run_color_pass_with(
    plan: &OutputPlan,
    planes: LinearPlanes<'_>,
    slots: &[SlotState],
    state: &mut ColorState,
    dt: f32,
    out: &mut EncodedBuffers,
) {
    if plan.power.estimates() {
        state.limiter.adopt(&plan.power);
        estimate(plan, planes, slots, &mut state.limiter);
        state.limiter.update(&plan.power, dt);
        let gains = plan.power.limits().then_some(&state.limiter);
        encode_all(plan, planes, slots, gains, out);
    } else {
        encode_all(plan, planes, slots, None, out);
    }
}

/// Pass A: fixed-point current of every estimated segment pixel into its sum cell.
fn estimate(
    plan: &OutputPlan,
    planes: LinearPlanes<'_>,
    slots: &[SlotState],
    st: &mut LimiterState,
) {
    let sums = st.begin_sums();
    for seg in plan.segments.iter() {
        let Some(src) = plan.power_src.get(usize::from(seg.power)) else {
            continue;
        };
        let cell = plan.power.src_cells(src.zone, src.class, src.fuse).sum;
        if cell == lux_color::power::NO_INDEX {
            continue;
        }
        let Some(prog) = plan.color_programs.get(usize::from(seg.color)) else {
            continue;
        };
        let bpp = prog.layout.bytes_per_px;
        if !segment_writes(seg, bpp)
            || segment_bytes(seg, bpp).is_none_or(|r| r.end > plan.arena_bytes as usize)
        {
            continue;
        }
        let live = segment_live(plan, seg, slots);
        let mut acc = 0u64;
        let mut pix = i64::from(seg.pix_start);
        let step = i64::from(seg.pix_step);
        for _ in 0..seg.count {
            let rgbw = usize::try_from(pix).map_or([0.0; 4], |p| planes.get(p));
            acc += u64::from(pixel_units(pixel_duties_live(prog, rgbw, live), src.ma));
            pix += step;
        }
        if let Some(s) = sums.get_mut(cell as usize) {
            *s += acc;
        }
    }
}

/// Pass B (or the only pass): encodes every segment, with the limiter's gains when given.
fn encode_all(
    plan: &OutputPlan,
    planes: LinearPlanes<'_>,
    slots: &[SlotState],
    limiter: Option<&LimiterState>,
    out: &mut EncodedBuffers,
) {
    for w in &mut out.written {
        *w = false;
    }
    let arena: &mut [u8] = &mut out.arena;
    for seg in plan.segments.iter() {
        let Some(prog) = plan.color_programs.get(usize::from(seg.color)) else {
            continue;
        };
        let mut live = segment_live(plan, seg, slots);
        if let (Some(st), Some(src)) = (limiter, plan.power_src.get(usize::from(seg.power))) {
            live.gain = st.pixel_gain(plan.power.src_cells(src.zone, src.class, src.fuse));
        }
        let Some(range) = segment_bytes(seg, prog.layout.bytes_per_px) else {
            continue;
        };
        let Some(dst) = arena.get_mut(range) else {
            continue;
        };
        encode_segment_live(
            prog,
            planes,
            seg.pix_start,
            seg.pix_step,
            seg.count,
            live,
            dst,
            usize::from(seg.dst_stride),
        );
        if let Some(w) = out.written.get_mut(usize::from(seg.device)) {
            *w = true;
        }
    }
    out.plan_epoch = plan.epoch;
}

/// Copies each device's black template into a freshly installed arena (once per arena,
/// non-steady-state) and clears the rest of the arena.
pub fn install_black(plan: &OutputPlan, out: &mut EncodedBuffers) {
    out.arena.fill(0);
    for dev in plan.devices.iter() {
        let start = dev.payload.start as usize;
        let end = start + dev.black.len();
        if let Some(dst) = out.arena.get_mut(start..end) {
            dst.copy_from_slice(&dev.black);
        }
    }
    for w in &mut out.written {
        *w = false;
    }
    out.plan_epoch = plan.epoch;
}
