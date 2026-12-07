//! Colour pass orchestration (Render thread, 04 §5.11): runs `lux-color` kernels over every
//! plan segment into the frame's encoded arena. RT-safe: no allocation, no locks, no panics.

use lux_color::{LinearPlanes, SegmentLive, encode_segment_live};
use lux_core::rt::SlotState;

use crate::frame::EncodedBuffers;
use crate::plan::{BrightnessRt, OutputPlan};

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

/// Encodes the master frame into `out` for `plan`. Brightness per segment is
/// `fixed · slots[controller].resolved · slots[port].resolved`. Gaps keep the black template
/// written when the arena was installed. Marks devices written and stamps
/// `out.plan_epoch = plan.epoch`.
///
/// If the arena is smaller than `plan.arena_bytes` (replacement buffers not installed yet),
/// segments that do not fit are skipped and their devices are not marked written.
pub fn run_color_pass(
    plan: &OutputPlan,
    planes: LinearPlanes<'_>,
    slots: &[SlotState],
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
        let live = plan.brightness.get(usize::from(seg.bright)).map_or(
            SegmentLive::brightness(1.0),
            |b| SegmentLive {
                brightness: resolve_brightness(b, slots),
                white_amount: resolve_white(b, slots),
            },
        );
        let stride = usize::from(seg.dst_stride);
        let start = seg.dst as usize;
        let len = (seg.count as usize)
            .saturating_sub(1)
            .saturating_mul(stride)
            .saturating_add(usize::from(prog.layout.bytes_per_px));
        let Some(dst) = start
            .checked_add(len)
            .and_then(|end| arena.get_mut(start..end))
        else {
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
            stride,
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
