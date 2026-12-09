//! CPU colour kernels (04 §5.10), stage order of 04 §5.1 (errata E16):
//!
//! brightness (`output · port · prop`, errata E8) → look curve (`c^g`, M1) → calibration
//! matrix → gamut / over-range map → explicit-W merge + greedy W extraction → power-limit
//! gain (stage 9, [`crate::power`]) → encode curve → 8- or 16-bit quantize → pack in wire
//! order, 16-bit MSB first (04 §5.1 stages 1–5 and 9–12, §5.9).
//!
//! These functions are the reference of the GPU colour path ([`crate::gpu`]): the WGSL
//! mirrors them operation for operation.
//!
//! RT code: no allocation, no locks, no panics. Non-finite inputs encode as black.

use lux_ic::{BitDepth, Emitter};
use lux_model::doc::output::GamutMode;

use crate::program::{ColorProgram, EncodeRt, ExtractPlan, mat_mul};

/// Rec.709 luminance weights (device-space luma for `Calibration::Native`, 04 §5.4).
pub const LUMA_709: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Borrowed linear frame planes (premultiplied; the colour pass treats α as already applied).
#[derive(Copy, Clone, Debug)]
pub struct LinearPlanes<'a> {
    /// Red.
    pub r: &'a [f32],
    /// Green.
    pub g: &'a [f32],
    /// Blue.
    pub b: &'a [f32],
    /// Explicit white request.
    pub w: &'a [f32],
}

impl LinearPlanes<'_> {
    /// Linear `[r, g, b, w]` of pixel `i`; components missing from a short plane read as 0.
    #[inline]
    #[must_use]
    pub fn get(&self, i: usize) -> [f32; 4] {
        [
            self.r.get(i).copied().unwrap_or(0.0),
            self.g.get(i).copied().unwrap_or(0.0),
            self.b.get(i).copied().unwrap_or(0.0),
            self.w.get(i).copied().unwrap_or(0.0),
        ]
    }
}

#[inline]
fn finite_or_zero(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

#[inline]
fn max3(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2])
}

#[inline]
fn min3(c: [f32; 3]) -> f32 {
    c[0].min(c[1]).min(c[2])
}

/// Stage 4 (04 §5.4): negatives desaturate toward luminance, > 1 scales by `1/max`
/// (`Preserve`), or per-channel clamp (`Clip`).
#[inline]
#[must_use]
pub fn gamut_map(mode: &GamutMode, c: [f32; 3]) -> [f32; 3] {
    match mode {
        GamutMode::Clip => c.map(|x| x.clamp(0.0, 1.0)),
        // Knee is rejected at compile time in M0; map it like Preserve if it ever arrives.
        GamutMode::Preserve | GamutMode::Knee { .. } => {
            let mut c = c;
            let mn = min3(c);
            if mn < 0.0 {
                let y = c[0] * LUMA_709[0] + c[1] * LUMA_709[1] + c[2] * LUMA_709[2];
                if y <= 0.0 {
                    return [0.0; 3];
                }
                let t = y / (y - mn);
                c = c.map(|x| (y + t * (x - y)).max(0.0));
            }
            limit_over(mode, c)
        }
    }
}

/// The over-range half of stage 4, re-applied after the W merge/spill so that adding white
/// never shifts hue by clipping (`Preserve`) or exceeds full duty (`Clip`).
#[inline]
fn limit_over(mode: &GamutMode, c: [f32; 3]) -> [f32; 3] {
    match mode {
        GamutMode::Clip => c.map(|x| x.clamp(0.0, 1.0)),
        GamutMode::Preserve | GamutMode::Knee { .. } => {
            let mx = max3(c);
            if mx > 1.0 { c.map(|x| x / mx) } else { c }
        }
    }
}

/// Live parameters of one segment, resolved from slots by the colour pass (04 §6, M1 item
/// 04-7): they change without recompiling the [`ColorProgram`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SegmentLive {
    /// Stage 1 brightness: output · port · prop (errata E8).
    pub brightness: f32,
    /// Stage 5 extraction amount (`/outputs/{controllerId}/white_amount`), replacing the
    /// program's compiled amount for greedy (RGBW) programs; `None` keeps the compiled one.
    /// Ignored by RGB programs.
    pub white_amount: Option<f32>,
    /// Stage 9 power-limit gain of the segment's zone and class (04 §6.3), in `[0, 1]`; 1
    /// when the segment is not limited.
    pub gain: f32,
}

impl SegmentLive {
    /// Brightness only (the compiled extraction amount, no limiting).
    #[must_use]
    pub const fn brightness(brightness: f32) -> Self {
        Self {
            brightness,
            white_amount: None,
            gain: 1.0,
        }
    }
}

/// Stages 1–5 for one pixel: returns emitter duties `[r, g, b, w]` in `[0, 1]` (w is 0 for
/// RGB programs, whose explicit W is merged into RGB).
#[inline]
#[must_use]
pub fn pixel_duties(prog: &ColorProgram, rgbw: [f32; 4], brightness: f32) -> [f32; 4] {
    pixel_duties_live(prog, rgbw, SegmentLive::brightness(brightness))
}

/// [`pixel_duties`] with live parameters.
#[inline]
#[must_use]
pub fn pixel_duties_live(prog: &ColorProgram, rgbw: [f32; 4], live: SegmentLive) -> [f32; 4] {
    let k = finite_or_zero(live.brightness).max(0.0);
    let [mut r, mut g, mut b, w] = rgbw.map(|x| finite_or_zero(x) * k);
    // Stage 2: look curve on the colour channels (negatives pass through unchanged).
    if let Some(gamma) = prog.look_gamma {
        for c in [&mut r, &mut g, &mut b] {
            if *c > 0.0 {
                *c = c.powf(gamma);
            }
        }
    }
    // Stage 3.
    let c = mat_mul(&prog.m, [r, g, b]).map(finite_or_zero);
    // Stage 4.
    let mut c = gamut_map(&prog.gamut, c);
    let w_req = w.max(0.0);
    // Stage 5.
    match prog.extract {
        ExtractPlan::Rgb { white_rgb } => {
            if w_req > 0.0 {
                for (ci, wi) in c.iter_mut().zip(white_rgb) {
                    *ci += w_req * wi;
                }
                c = limit_over(&prog.gamut, c);
            }
            [c[0], c[1], c[2], 0.0]
        }
        ExtractPlan::Greedy { w_vec, amount } => {
            let amount = live
                .white_amount
                .map_or(amount, |a| finite_or_zero(a).clamp(0.0, 1.0));
            let mut w_emit = w_req.min(1.0);
            let excess = w_req - w_emit;
            if excess > 0.0 {
                for (ci, wi) in c.iter_mut().zip(w_vec) {
                    *ci += excess * wi;
                }
                c = limit_over(&prog.gamut, c);
            }
            if amount > 0.0 {
                let mut kmax = f32::INFINITY;
                for (ci, wi) in c.iter().zip(w_vec) {
                    if wi > 0.0 {
                        kmax = kmax.min(ci / wi);
                    }
                }
                if kmax.is_finite() {
                    let k = (kmax * amount).clamp(0.0, 1.0 - w_emit);
                    for (ci, wi) in c.iter_mut().zip(w_vec) {
                        *ci = (*ci - k * wi).max(0.0);
                    }
                    w_emit += k;
                }
            }
            [c[0], c[1], c[2], w_emit]
        }
    }
}

/// Stage 10: the encode curve, `duty → code` in `[0, 1]`.
#[inline]
#[must_use]
pub fn encode_unit(encode: &EncodeRt, duty: f32) -> f32 {
    let d = finite_or_zero(duty).clamp(0.0, 1.0);
    let code = match encode {
        EncodeRt::Identity => d,
        EncodeRt::Pow { inv_g } => {
            if d > 0.0 {
                d.powf(*inv_g)
            } else {
                0.0
            }
        }
    };
    code.clamp(0.0, 1.0)
}

/// Stages 10–11: encode curve and 8-bit quantization (round to nearest).
#[inline]
#[must_use]
pub fn encode_code8(encode: &EncodeRt, duty: f32) -> u8 {
    // The code is in [0, 1], so the cast cannot truncate beyond the intended rounding.
    (encode_unit(encode, duty) * 255.0 + 0.5) as u8
}

/// Stages 10–11 for 16-bit outputs (04 §5.9): round to nearest of `code · 65535`.
#[inline]
#[must_use]
pub fn encode_code16(encode: &EncodeRt, duty: f32) -> u16 {
    (encode_unit(encode, duty) * 65535.0 + 0.5) as u16
}

/// Stages 10–12 for one pixel's emitter duties `[r, g, b, w]`: encode, quantize to the
/// layout's depth and pack in wire order (16-bit MSB first; a `Fixed(v)` slot is `v`, or
/// `v · 257` = `[v, v]` on 16-bit layouts). `out` shorter than the layout leaves the excess
/// slots unwritten.
#[inline]
pub fn pack_duties(prog: &ColorProgram, d: [f32; 4], out: &mut [u8]) {
    match prog.layout.depth {
        BitDepth::B8 => {
            let codes = d.map(|x| encode_code8(&prog.encode, x));
            for (slot, e) in out.iter_mut().zip(prog.layout.emitters.iter()) {
                *slot = match e {
                    Emitter::R => codes[0],
                    Emitter::G => codes[1],
                    Emitter::B => codes[2],
                    Emitter::W => codes[3],
                    Emitter::Fixed(v) => *v,
                    // Rejected at compile time.
                    Emitter::Ww | Emitter::Cw | Emitter::A | Emitter::Uv | Emitter::Lime => 0,
                };
            }
        }
        BitDepth::B16 => {
            let codes = d.map(|x| encode_code16(&prog.encode, x));
            for (slot, e) in out
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(prog.layout.emitters.iter())
            {
                let v = match e {
                    Emitter::R => codes[0],
                    Emitter::G => codes[1],
                    Emitter::B => codes[2],
                    Emitter::W => codes[3],
                    Emitter::Fixed(v) => u16::from(*v) * 257,
                    Emitter::Ww | Emitter::Cw | Emitter::A | Emitter::Uv | Emitter::Lime => 0,
                };
                *slot = v.to_be_bytes();
            }
        }
    }
}

/// Stage 9: the power-limit gain (pixel-uniform, hue-preserving, 04 §6.3 P2). A gain of 1
/// leaves the duties untouched.
#[inline]
#[must_use]
pub fn limit_duties(d: [f32; 4], gain: f32) -> [f32; 4] {
    if gain == 1.0 { d } else { d.map(|x| x * gain) }
}

/// Encodes one pixel into `out` (`prog.layout.bytes_per_px` bytes, wire order). `out` shorter
/// than the layout leaves the excess slots unwritten.
#[inline]
pub fn encode_pixel(prog: &ColorProgram, rgbw: [f32; 4], brightness: f32, out: &mut [u8]) {
    encode_pixel_live(prog, rgbw, SegmentLive::brightness(brightness), out);
}

/// [`encode_pixel`] with live parameters.
#[inline]
pub fn encode_pixel_live(prog: &ColorProgram, rgbw: [f32; 4], live: SegmentLive, out: &mut [u8]) {
    let d = limit_duties(pixel_duties_live(prog, rgbw, live), live.gain);
    pack_duties(prog, d, out);
}

/// Encodes `count` pixels starting at pixel `pix_start` (stepping `pix_step`, ±1) into `out`,
/// writing `prog.layout.bytes_per_px` bytes per pixel at stride `dst_stride`. `out` starts at
/// the segment's first byte. `brightness` is the product of output · port · prop brightness
/// (stage 1; errata E8). Pixels outside the planes encode as black; pixels that do not fit in
/// `out` are skipped (a plan bug, never a panic).
#[allow(clippy::too_many_arguments)] // signature fixed by the M0 interface contract
pub fn encode_segment(
    prog: &ColorProgram,
    planes: LinearPlanes<'_>,
    pix_start: u32,
    pix_step: i32,
    count: u32,
    brightness: f32,
    out: &mut [u8],
    dst_stride: usize,
) {
    encode_segment_live(
        prog,
        planes,
        pix_start,
        pix_step,
        count,
        SegmentLive::brightness(brightness),
        out,
        dst_stride,
    );
}

/// [`encode_segment`] with live parameters (the colour pass resolves them from slots).
#[allow(clippy::too_many_arguments)] // mirrors `encode_segment`
pub fn encode_segment_live(
    prog: &ColorProgram,
    planes: LinearPlanes<'_>,
    pix_start: u32,
    pix_step: i32,
    count: u32,
    live: SegmentLive,
    out: &mut [u8],
    dst_stride: usize,
) {
    let bpp = usize::from(prog.layout.bytes_per_px);
    if bpp == 0 || dst_stride < bpp {
        return;
    }
    let mut pix = i64::from(pix_start);
    let step = i64::from(pix_step);
    for chunk in out.chunks_mut(dst_stride).take(count as usize) {
        let Some(dst) = chunk.get_mut(..bpp) else {
            break;
        };
        let rgbw = usize::try_from(pix).map_or([0.0; 4], |p| planes.get(p));
        encode_pixel_live(prog, rgbw, live, dst);
        pix += step;
    }
}

#[cfg(test)]
mod tests {
    use lux_ic::{BitDepth, ChannelLayout, ColorOrder, IcDb};
    use lux_model::doc::output::{ColorProfile, EncodeCurve, ExtractMode, ExtractionSettings};
    use proptest::prelude::*;
    use smallvec::smallvec;

    use super::*;
    use crate::program::compile_color_program;

    fn prog(ic: &str, order: Option<ColorOrder>, profile: &ColorProfile) -> ColorProgram {
        let db = IcDb::builtin().unwrap();
        let spec = db.get(ic).unwrap();
        let l = spec.layout(order.as_ref(), None).unwrap();
        compile_color_program(profile, spec, &l).unwrap()
    }

    fn px(p: &ColorProgram, rgbw: [f32; 4], k: f32) -> Vec<u8> {
        let mut out = vec![0u8; usize::from(p.layout.bytes_per_px)];
        encode_pixel(p, rgbw, k, &mut out);
        out
    }

    #[test]
    fn live_white_amount_replaces_the_compiled_amount() {
        let p = prog("sk6812_rgbw", None, &ColorProfile::default());
        let c = [0.6, 0.4, 0.2, 0.0];
        let at = |a: Option<f32>| {
            pixel_duties_live(
                &p,
                c,
                SegmentLive {
                    brightness: 1.0,
                    white_amount: a,
                    gain: 1.0,
                },
            )
        };
        let close = |x: [f32; 4], y: [f32; 4]| x.iter().zip(y).all(|(a, b)| (a - b).abs() < 1e-5);
        // Compiled amount 1: all common white goes to W.
        assert!(close(at(None), [0.4, 0.2, 0.0, 0.2]), "{:?}", at(None));
        assert!(close(at(Some(1.0)), at(None)));
        assert!(
            close(at(Some(0.5)), [0.5, 0.3, 0.1, 0.1]),
            "{:?}",
            at(Some(0.5))
        );
        assert!(close(at(Some(0.0)), [0.6, 0.4, 0.2, 0.0]));
        // Out-of-range and NaN live values clamp / read as 0.
        assert!(close(at(Some(7.0)), at(Some(1.0))));
        assert!(close(at(Some(f32::NAN)), at(Some(0.0))));
        // RGB programs ignore it.
        let rgb = prog("ws2811", None, &ColorProfile::default());
        let live = SegmentLive {
            brightness: 1.0,
            white_amount: Some(0.0),
            gain: 1.0,
        };
        assert_eq!(pixel_duties_live(&rgb, c, live), pixel_duties(&rgb, c, 1.0));
        // Encoded through the segment kernel.
        let mut out = [0u8; 4];
        let planes_r = [0.6f32];
        let planes_g = [0.4f32];
        let planes_b = [0.2f32];
        let planes_w = [0.0f32];
        let planes = LinearPlanes {
            r: &planes_r,
            g: &planes_g,
            b: &planes_b,
            w: &planes_w,
        };
        encode_segment_live(
            &p,
            planes,
            0,
            1,
            1,
            SegmentLive {
                brightness: 1.0,
                white_amount: Some(0.5),
                gain: 1.0,
            },
            &mut out,
            4,
        );
        // sk6812 RGBW wire order GRBW, linear encode.
        assert_eq!(out, [77, 128, 26, 26]);
    }

    #[test]
    fn rgb_order_and_quantize() {
        let p = prog("ws2812b", None, &ColorProfile::default());
        // GRB wire order.
        assert_eq!(px(&p, [1.0, 0.5, 0.0, 0.0], 1.0), [128, 255, 0]);
        assert_eq!(px(&p, [1.0, 0.5, 0.0, 0.0], 0.5), [64, 128, 0]);
        // 1/255 boundaries: 0.5/255 rounds up, just below rounds down.
        assert_eq!(px(&p, [0.0, 0.499 / 255.0, 0.0, 0.0], 1.0)[0], 0);
        assert_eq!(px(&p, [0.0, 0.501 / 255.0, 0.0, 0.0], 1.0)[0], 1);
        let p = prog("ws2811", Some(ColorOrder::Bgr), &ColorProfile::default());
        assert_eq!(px(&p, [0.2, 0.4, 0.6, 0.0], 1.0), [153, 102, 51]);
    }

    #[test]
    fn rgb_merges_explicit_white() {
        let p = prog("generic_rgb8", None, &ColorProfile::default());
        assert_eq!(px(&p, [0.0, 0.0, 0.0, 0.5], 1.0), [128, 128, 128]);
        // Red + white over range: hue-preserving scale (Preserve).
        assert_eq!(px(&p, [1.0, 0.0, 0.0, 1.0], 1.0), [255, 128, 128]);
    }

    #[test]
    fn gamut_preserve_and_clip() {
        let p = prog("generic_rgb8", None, &ColorProfile::default());
        // HDR: scaled by 1/max.
        assert_eq!(px(&p, [2.0, 1.0, 0.0, 0.0], 1.0), [255, 128, 0]);
        // Negative: desaturated toward luma so that min == 0.
        let d = pixel_duties(&p, [1.0, -0.1, 0.0, 0.0], 1.0);
        assert!(d.iter().all(|x| *x >= 0.0) && d[1].abs() < 1e-6, "{d:?}");
        // All-negative luma: black.
        assert_eq!(px(&p, [-1.0, -1.0, -1.0, 0.0], 1.0), [0, 0, 0]);
        let clip = ColorProfile {
            gamut: GamutMode::Clip,
            ..ColorProfile::default()
        };
        let p = prog("generic_rgb8", None, &clip);
        assert_eq!(px(&p, [2.0, 0.5, -1.0, 0.0], 1.0), [255, 128, 0]);
    }

    #[test]
    fn rgbw_greedy_extraction() {
        let p = prog("sk6812_rgbw", None, &ColorProfile::default());
        // White → all on W (GRBW).
        assert_eq!(px(&p, [1.0, 1.0, 1.0, 0.0], 1.0), [0, 0, 0, 255]);
        // Pink: min(rgb) = 0.4 extracted.
        assert_eq!(px(&p, [1.0, 0.4, 0.6, 0.0], 1.0), [0, 153, 51, 102]);
        // Explicit W first, extraction limited by W capacity.
        let d = pixel_duties(&p, [1.0, 1.0, 1.0, 0.5], 1.0);
        assert_eq!(d, [0.5, 0.5, 0.5, 1.0]);
        // Explicit W beyond capacity spills into RGB.
        let d = pixel_duties(&p, [0.0, 0.0, 0.0, 1.5], 1.0);
        assert_eq!(d, [0.5, 0.5, 0.5, 1.0]);
        // Extraction off: W only from the explicit request.
        let off = ColorProfile {
            extraction: ExtractionSettings {
                mode: ExtractMode::Off,
                ..ExtractionSettings::default()
            },
            ..ColorProfile::default()
        };
        let p = prog("sk6812_rgbw", None, &off);
        assert_eq!(px(&p, [1.0, 1.0, 1.0, 0.2], 1.0), [255, 255, 255, 51]);
    }

    #[test]
    fn receiver_gamma() {
        let prof = ColorProfile {
            encode: EncodeCurve::ReceiverGamma(2.0),
            ..ColorProfile::default()
        };
        let p = prog("generic_rgb8", None, &prof);
        // 0.25^(1/2) = 0.5 → 128.
        assert_eq!(px(&p, [0.25, 0.0, 1.0, 0.0], 1.0), [128, 0, 255]);
    }

    #[test]
    fn gains_and_look_gamma_goldens() {
        use lux_model::doc::output::{Calibration, LookCurve};
        // ws2811 with RGB order: wire = [r, g, b].
        let gains = ColorProfile {
            calibration: Calibration::Gains {
                r: 1.0,
                g: 0.5,
                b: 0.25,
            },
            ..ColorProfile::default()
        };
        let p = prog("ws2811", Some(ColorOrder::Rgb), &gains);
        assert_eq!(px(&p, [1.0, 1.0, 1.0, 0.0], 1.0), [255, 128, 64]);
        // Explicit W on an RGB device merges as the calibrated white.
        assert_eq!(px(&p, [0.0, 0.0, 0.0, 1.0], 1.0), [255, 128, 64]);
        let look = ColorProfile {
            look: LookCurve::Gamma(2.0),
            ..ColorProfile::default()
        };
        let p = prog("ws2811", Some(ColorOrder::Rgb), &look);
        // 0.5^2 = 0.25 → 64; brightness is applied before the curve (stage 1 → 2).
        assert_eq!(px(&p, [0.5, 1.0, 0.0, 0.0], 1.0), [64, 255, 0]);
        assert_eq!(px(&p, [1.0, 0.0, 0.0, 0.0], 0.5), [64, 0, 0]);
    }

    #[test]
    fn non_finite_is_black() {
        let p = prog("sk6812_rgbw", None, &ColorProfile::default());
        assert_eq!(
            px(&p, [f32::NAN, f32::INFINITY, 0.0, 0.0], 1.0),
            [0, 0, 0, 0]
        );
        assert_eq!(px(&p, [1.0, 1.0, 1.0, 1.0], f32::NAN), [0, 0, 0, 0]);
    }

    #[test]
    fn fixed_slots() {
        let layout = ChannelLayout::new(
            smallvec![Emitter::Fixed(255), Emitter::R, Emitter::G, Emitter::B],
            BitDepth::B8,
        );
        let p = ColorProgram::default_for(&layout).unwrap();
        assert_eq!(px(&p, [1.0, 0.0, 0.0, 0.0], 1.0), [255, 255, 0, 0]);
    }

    #[test]
    fn sixteen_bit_msb_first_and_fixed() {
        let db = IcDb::builtin().unwrap();
        let spec = db.get("sk6812_rgbw").unwrap();
        let l = spec.layout(None, Some(BitDepth::B16)).unwrap();
        let p = compile_color_program(&ColorProfile::default(), spec, &l).unwrap();
        assert_eq!(p.layout.bytes_per_px, 8);
        // GRBW: pink keeps r = 1 - 0.4, g = 0, b = 0.2, w = 0.4.
        let out = px(&p, [1.0, 0.4, 0.6, 0.0], 1.0);
        let code = |x: f32| ((x * 65535.0 + 0.5) as u16).to_be_bytes();
        let mut want = Vec::new();
        for x in [0.0, 0.6, 0.2, 0.4] {
            want.extend(code(x));
        }
        assert_eq!(out, want);
        assert_eq!(encode_code16(&EncodeRt::Identity, 1.0), 65535);
        assert_eq!(encode_code16(&EncodeRt::Identity, 0.5 / 65535.0 + 1e-9), 1);
        let fixed = ChannelLayout::new(smallvec![Emitter::Fixed(0x12), Emitter::R], BitDepth::B16);
        let p = ColorProgram::default_for(&fixed).unwrap();
        assert_eq!(px(&p, [1.0, 0.0, 0.0, 0.0], 1.0), [0x12, 0x12, 0xFF, 0xFF]);
    }

    #[test]
    fn limit_gain_scales_duties_before_the_encode_curve() {
        let prof = ColorProfile {
            encode: EncodeCurve::ReceiverGamma(2.0),
            ..ColorProfile::default()
        };
        let p = prog("generic_rgb8", None, &prof);
        let mut out = [0u8; 3];
        let live = SegmentLive {
            gain: 0.25,
            ..SegmentLive::brightness(1.0)
        };
        encode_pixel_live(&p, [1.0, 0.0, 0.0, 0.0], live, &mut out);
        // duty 0.25 → code 0.25^(1/2) = 0.5 → 128.
        assert_eq!(out, [128, 0, 0]);
    }

    #[test]
    fn segment_reverse_stride_and_bounds() {
        let p = prog("generic_rgb8", None, &ColorProfile::default());
        let r = [0.0, 0.2, 0.4, 0.6];
        let z = [0.0; 4];
        let planes = LinearPlanes {
            r: &r,
            g: &z,
            b: &z,
            w: &[],
        };
        let mut out = [0xAAu8; 12];
        // Reverse from pixel 3; pixel -1 (past the start) would be black but count stops first.
        encode_segment(&p, planes, 3, -1, 4, 1.0, &mut out, 3);
        assert_eq!(out, [153, 0, 0, 102, 0, 0, 51, 0, 0, 0, 0, 0]);
        // Stride larger than bpp leaves the gaps untouched; pixels past the planes are black.
        let mut out = [0xAAu8; 8];
        encode_segment(&p, planes, 3, 1, 2, 1.0, &mut out, 4);
        assert_eq!(out, [153, 0, 0, 0xAA, 0, 0, 0, 0xAA]);
        // Output too short: writes what fits, never panics.
        let mut out = [0u8; 4];
        encode_segment(&p, planes, 0, 1, 4, 1.0, &mut out, 3);
        assert_eq!(out, [0, 0, 0, 0]);
        // Negative indices encode black.
        let mut out = [1u8; 6];
        encode_segment(&p, planes, 0, -1, 2, 1.0, &mut out, 3);
        assert_eq!(out, [0; 6]);
    }

    proptest! {
        /// Duties are always in [0, 1].
        #[test]
        fn duties_in_range(
            r in -4.0f32..4.0, g in -4.0f32..4.0, b in -4.0f32..4.0, w in -1.0f32..3.0,
            k in 0.0f32..1.5, rgbw in any::<bool>(), clip in any::<bool>(),
        ) {
            let prof = ColorProfile {
                gamut: if clip { GamutMode::Clip } else { GamutMode::Preserve },
                ..ColorProfile::default()
            };
            let p = prog(if rgbw { "sk6812_rgbw" } else { "generic_rgb8" }, None, &prof);
            let d = pixel_duties(&p, [r, g, b, w], k);
            for x in d {
                prop_assert!((0.0..=1.0).contains(&x), "{d:?}");
            }
        }

        /// Greedy extraction conserves colour: rgb_in == rgb_out + k · w_vec (04 §5.5, §17.3)
        /// for in-gamut input without explicit W.
        #[test]
        fn extraction_conserves_colour(
            r in 0.0f32..1.0, g in 0.0f32..1.0, b in 0.0f32..1.0, amount in 0.0f32..=1.0,
        ) {
            let prof = ColorProfile {
                extraction: ExtractionSettings { amount, ..ExtractionSettings::default() },
                ..ColorProfile::default()
            };
            let p = prog("sk6812_rgbw", None, &prof);
            let d = pixel_duties(&p, [r, g, b, 0.0], 1.0);
            for (i, x) in [r, g, b].into_iter().enumerate() {
                prop_assert!((d[i] + d[3] - x).abs() < 1e-5, "{d:?}");
            }
            prop_assert!(d[0].min(d[1]).min(d[2]) >= 0.0);
        }

        /// Preserve keeps hue ratios of in-range positive colours scaled over range.
        #[test]
        fn preserve_keeps_ratios(r in 0.01f32..4.0, g in 0.01f32..4.0, b in 0.01f32..4.0) {
            let c = gamut_map(&GamutMode::Preserve, [r, g, b]);
            prop_assert!((c[0] * g - c[1] * r).abs() < 1e-4 * r.max(g));
            prop_assert!(max3(c) <= 1.0 + 1e-6);
        }

        /// Quantization is monotone in duty.
        #[test]
        fn quantize_monotone(a in 0.0f32..=1.0, b in 0.0f32..=1.0, g in 1.0f32..3.0) {
            for e in [EncodeRt::Identity, EncodeRt::Pow { inv_g: 1.0 / g }] {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                prop_assert!(encode_code8(&e, lo) <= encode_code8(&e, hi));
            }
        }
    }
}
