//! Frames and blend kernels (02 §5.5).
//!
//! A [`Frame`] is a per-pixel buffer over the stage in SoA layout: five `f32` planes
//! (premultiplied linear R, G, B, explicit-white W, and α), each `padded_len` long (multiple of
//! 64) and 64-byte aligned. Allocated once per epoch (non-RT); cleared/blended in place (RT).

use lux_core::mem::AlignedBuf;
use lux_graph::{FrameMut, FrameRef};
pub use lux_model::doc::graph::BlendMode;

/// Pixel alignment of frame planes.
pub const FRAME_PAD: usize = 64;

/// SoA frame buffer.
#[derive(Clone, Debug)]
pub struct Frame {
    len: usize,
    r: AlignedBuf<f32>,
    g: AlignedBuf<f32>,
    b: AlignedBuf<f32>,
    w: AlignedBuf<f32>,
    a: AlignedBuf<f32>,
}

impl Frame {
    /// Transparent-black frame for `len` pixels (allocates; non-RT).
    #[must_use]
    pub fn new(len: usize) -> Self {
        let padded = len.div_ceil(FRAME_PAD) * FRAME_PAD;
        let plane = || AlignedBuf::filled(padded, 0.0f32);
        Self {
            len,
            r: plane(),
            g: plane(),
            b: plane(),
            w: plane(),
            a: plane(),
        }
    }

    /// Pixel count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if zero pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Read view over the `len` live pixels.
    #[must_use]
    pub fn view(&self) -> FrameRef<'_> {
        let n = self.len;
        FrameRef {
            r: &self.r[..n],
            g: &self.g[..n],
            b: &self.b[..n],
            w: &self.w[..n],
            a: &self.a[..n],
        }
    }

    /// Mutable view over the `len` live pixels.
    pub fn view_mut(&mut self) -> FrameMut<'_> {
        let n = self.len;
        FrameMut {
            r: &mut self.r[..n],
            g: &mut self.g[..n],
            b: &mut self.b[..n],
            w: &mut self.w[..n],
            a: &mut self.a[..n],
        }
    }

    /// Sets every pixel to transparent black (RT-safe).
    pub fn clear(&mut self) {
        self.view_mut().clear();
    }
}

/// Frames at least this long are split across the render pool by [`blend`] (when called
/// from inside a rayon pool).
pub const PAR_BLEND_MIN: usize = 32_768;

/// Composites `src` onto `dst` in place: `dst = blend(mode, dst, src · gain · opacity)`, with
/// `gain` scaling colour (intensity) and `opacity` scaling colour and α (05 §5.2). Both views
/// must have equal length (extra pixels of the longer view are left untouched). RT-safe, no
/// allocation; splits work across the current rayon pool for large frames when called from one
/// of its threads.
///
/// Notation (05 §5.3): `s' = s·o·g` (colour), `s'a = sa·o` (α); `d`, `da` the destination;
/// straight colours `S = s'/s'a`, `D = d/da` (0/0 := 0). W is a fourth colour channel. Unless
/// stated otherwise α = `s'a + da·(1 − s'a)` and separable modes use the W3C premultiplied form
/// `C = s'a·da·B(S, D) + s'·(1 − da) + d·(1 − s'a)`:
///
/// | Mode | Formula |
/// |---|---|
/// | Normal | `C = s' + d·(1 − s'a)` |
/// | Add | `C = d + s'` |
/// | Multiply | `B = S·D` |
/// | Screen | `B = S + D − S·D` (HDR split) |
/// | Max / Min | `B = max(S, D)` / `min(S, D)` |
/// | Subtract | `C = max(d − s', 0)`, `A = da` |
/// | Difference | `B = abs(S − D)` |
/// | Overlay | `B = D ≤ ½ ? 2SD : 1 − 2(1 − S)(1 − D)` (HDR split) |
/// | SoftLight | W3C soft light (HDR split) |
/// | HardLight | Overlay with S and D swapped (HDR split) |
/// | Exclusion | `B = S + D − 2SD` (HDR split) |
/// | Mask / InverseMask / AlphaMask | `k = 1 − o + o·m`; `C = d·k`, `A = da·k` with `m = clamp(luma(s), 0, 1)`, `1 − m` or `sa` of the **pre-gain** source |
/// | Htp | `C = max(d, s')`, `A = max(da, s'a)` |
/// | Ltp | Normal where `s'a > 0`, else `d` unchanged |
///
/// HDR split (05 §5.4): `X₁ = min(X, 1)`, `B = B(S₁, D₁) + max(S − S₁, D − D₁)`. Straight
/// colours use `x / max(a, 1e-6)` (05 §5.7). `luma = 0.2126 R + 0.7152 G + 0.0722 B + W`.
pub fn blend(mode: BlendMode, dst: &mut FrameMut<'_>, src: FrameRef<'_>, opacity: f32, gain: f32) {
    let o = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let g = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
    let n = dst.len().min(src.r.len()).min(src.g.len()).min(src.b.len());
    let n = n.min(src.w.len()).min(src.a.len());
    let d = Planes {
        r: &mut dst.r[..n],
        g: &mut dst.g[..n],
        b: &mut dst.b[..n],
        w: &mut dst.w[..n],
        a: &mut dst.a[..n],
    };
    let s = FrameRef {
        r: &src.r[..n],
        g: &src.g[..n],
        b: &src.b[..n],
        w: &src.w[..n],
        a: &src.a[..n],
    };
    let par = n >= PAR_BLEND_MIN && rayon::current_thread_index().is_some();
    blend_split(mode, d, s, o, g, par);
}

/// Mutable plane set (split for parallel work).
struct Planes<'a> {
    r: &'a mut [f32],
    g: &'a mut [f32],
    b: &'a mut [f32],
    w: &'a mut [f32],
    a: &'a mut [f32],
}

impl<'a> Planes<'a> {
    fn split_at(self, mid: usize) -> (Planes<'a>, Planes<'a>) {
        let (r0, r1) = self.r.split_at_mut(mid);
        let (g0, g1) = self.g.split_at_mut(mid);
        let (b0, b1) = self.b.split_at_mut(mid);
        let (w0, w1) = self.w.split_at_mut(mid);
        let (a0, a1) = self.a.split_at_mut(mid);
        (
            Planes {
                r: r0,
                g: g0,
                b: b0,
                w: w0,
                a: a0,
            },
            Planes {
                r: r1,
                g: g1,
                b: b1,
                w: w1,
                a: a1,
            },
        )
    }
}

fn split_ref(s: FrameRef<'_>, mid: usize) -> (FrameRef<'_>, FrameRef<'_>) {
    let (r0, r1) = s.r.split_at(mid);
    let (g0, g1) = s.g.split_at(mid);
    let (b0, b1) = s.b.split_at(mid);
    let (w0, w1) = s.w.split_at(mid);
    let (a0, a1) = s.a.split_at(mid);
    (
        FrameRef {
            r: r0,
            g: g0,
            b: b0,
            w: w0,
            a: a0,
        },
        FrameRef {
            r: r1,
            g: g1,
            b: b1,
            w: w1,
            a: a1,
        },
    )
}

fn blend_split(mode: BlendMode, d: Planes<'_>, s: FrameRef<'_>, o: f32, g: f32, par: bool) {
    let n = d.r.len();
    if par && n >= PAR_BLEND_MIN {
        let mid = (n / 2).div_ceil(FRAME_PAD) * FRAME_PAD;
        let (d0, d1) = d.split_at(mid);
        let (s0, s1) = split_ref(s, mid);
        rayon::join(
            || blend_split(mode, d0, s0, o, g, par),
            || blend_split(mode, d1, s1, o, g, par),
        );
    } else {
        blend_range(mode, d, s, o, g);
    }
}

/// Luma weights `(R, G, B, W)` of [`luma`] (05 §5.3, `k_w = 1`).
pub const LUMA: [f32; 4] = [0.2126, 0.7152, 0.0722, 1.0];

/// Relative luminance of a premultiplied RGBW colour (05 §5.3; W counts as calibrated white).
#[inline(always)]
#[must_use]
pub fn luma(r: f32, g: f32, b: f32, w: f32) -> f32 {
    LUMA[0] * r + LUMA[1] * g + LUMA[2] * b + LUMA[3] * w
}

#[inline(always)]
fn straight(c: f32, a: f32) -> f32 {
    c / a.max(1.0e-6)
}

/// `B(S₁, D₁) + max(S − S₁, D − D₁)` (05 §5.4).
#[inline(always)]
fn hdr_split(s: f32, d: f32, f: impl Fn(f32, f32) -> f32) -> f32 {
    let (s1, d1) = (s.min(1.0), d.min(1.0));
    f(s1, d1) + (s - s1).max(d - d1)
}

#[inline(always)]
fn b_screen(s: f32, d: f32) -> f32 {
    s + d - s * d
}

#[inline(always)]
fn b_hard_light(s: f32, d: f32) -> f32 {
    if s <= 0.5 {
        2.0 * s * d
    } else {
        1.0 - 2.0 * (1.0 - s) * (1.0 - d)
    }
}

#[inline(always)]
fn b_soft_light(s: f32, d: f32) -> f32 {
    if s <= 0.5 {
        d - (1.0 - 2.0 * s) * d * (1.0 - d)
    } else {
        let e = if d <= 0.25 {
            ((16.0 * d - 12.0) * d + 4.0) * d
        } else {
            d.sqrt()
        };
        d + (2.0 * s - 1.0) * (e - d)
    }
}

/// `B(S, D)` of a separable mode on straight colours (`None` for the modes with a direct
/// premultiplied formula).
#[inline(always)]
fn separable(mode: BlendMode) -> Option<fn(f32, f32) -> f32> {
    Some(match mode {
        BlendMode::Multiply => |s, d| s * d,
        BlendMode::Screen => |s, d| hdr_split(s, d, b_screen),
        BlendMode::Max => f32::max,
        BlendMode::Min => f32::min,
        BlendMode::Difference => |s, d| (s - d).abs(),
        BlendMode::Overlay => |s, d| hdr_split(s, d, |s, d| b_hard_light(d, s)),
        BlendMode::SoftLight => |s, d| hdr_split(s, d, b_soft_light),
        BlendMode::HardLight => |s, d| hdr_split(s, d, b_hard_light),
        BlendMode::Exclusion => |s, d| hdr_split(s, d, |s, d| s + d - 2.0 * s * d),
        _ => return None,
    })
}

/// Blends one premultiplied RGBW + α pixel (the scalar reference of [`blend`], 05 §5.3).
///
/// `d` is the destination, `s` the **pre-gain** source; `o` and `g` are opacity and colour
/// gain (already sanitized: `o ∈ [0, 1]`, `g ≥ 0`). Returns the new destination pixel.
#[inline]
#[must_use]
pub fn blend_pixel(mode: BlendMode, d: [f32; 5], s: [f32; 5], o: f32, g: f32) -> [f32; 5] {
    let k = o * g;
    let sa = s[4] * o;
    let da = d[4];
    let sc = [s[0] * k, s[1] * k, s[2] * k, s[3] * k];
    let union = sa + da * (1.0 - sa);
    let mut out = [0.0; 5];
    match mode {
        BlendMode::Add => {
            for c in 0..4 {
                out[c] = d[c] + sc[c];
            }
            out[4] = union;
        }
        BlendMode::Subtract => {
            for c in 0..4 {
                out[c] = (d[c] - sc[c]).max(0.0);
            }
            out[4] = da;
        }
        BlendMode::Htp => {
            for c in 0..4 {
                out[c] = d[c].max(sc[c]);
            }
            out[4] = da.max(sa);
        }
        BlendMode::Ltp => {
            if sa > 0.0 {
                for c in 0..4 {
                    out[c] = sc[c] + d[c] * (1.0 - sa);
                }
                out[4] = union;
            } else {
                out = d;
            }
        }
        BlendMode::Mask | BlendMode::InverseMask | BlendMode::AlphaMask => {
            let m = mask_value(mode, s);
            let f = 1.0 - o + o * m;
            for c in 0..5 {
                out[c] = d[c] * f;
            }
        }
        _ => match separable(mode) {
            Some(b) => {
                for c in 0..4 {
                    let bv = b(straight(sc[c], sa), straight(d[c], da));
                    out[c] = sa * da * bv + sc[c] * (1.0 - da) + d[c] * (1.0 - sa);
                }
                out[4] = union;
            }
            // Normal.
            None => {
                for c in 0..4 {
                    out[c] = sc[c] + d[c] * (1.0 - sa);
                }
                out[4] = union;
            }
        },
    }
    out
}

/// The mask value `m` of the mask modes from the pre-gain source pixel.
#[inline(always)]
fn mask_value(mode: BlendMode, s: [f32; 5]) -> f32 {
    let lm = || luma(s[0], s[1], s[2], s[3]).clamp(0.0, 1.0);
    match mode {
        BlendMode::InverseMask => 1.0 - lm(),
        BlendMode::AlphaMask => s[4].clamp(0.0, 1.0),
        _ => lm(),
    }
}

fn blend_range(mode: BlendMode, d: Planes<'_>, s: FrameRef<'_>, o: f32, g: f32) {
    let n = d.r.len();
    // The common modes get dedicated loops (auto-vectorized); the rest share the scalar
    // reference, with the mode match hoisted out of the per-channel work by inlining.
    match mode {
        BlendMode::Add => {
            let k = o * g;
            for i in 0..n {
                let sa = s.a[i] * o;
                let da = d.a[i];
                d.r[i] += s.r[i] * k;
                d.g[i] += s.g[i] * k;
                d.b[i] += s.b[i] * k;
                d.w[i] += s.w[i] * k;
                d.a[i] = sa + da * (1.0 - sa);
            }
        }
        BlendMode::Normal => {
            let k = o * g;
            for i in 0..n {
                let sa = s.a[i] * o;
                let inv = 1.0 - sa;
                d.r[i] = s.r[i] * k + d.r[i] * inv;
                d.g[i] = s.g[i] * k + d.g[i] * inv;
                d.b[i] = s.b[i] * k + d.b[i] * inv;
                d.w[i] = s.w[i] * k + d.w[i] * inv;
                d.a[i] = sa + d.a[i] * inv;
            }
        }
        _ => {
            for i in 0..n {
                let px = blend_pixel(
                    mode,
                    [d.r[i], d.g[i], d.b[i], d.w[i], d.a[i]],
                    [s.r[i], s.g[i], s.b[i], s.w[i], s.a[i]],
                    o,
                    g,
                );
                d.r[i] = px[0];
                d.g[i] = px[1];
                d.b[i] = px[2];
                d.w[i] = px[3];
                d.a[i] = px[4];
            }
        }
    }
}

/// Copies `src` into `dst` (equal lengths; extra pixels untouched). RT-safe.
pub fn copy(dst: &mut FrameMut<'_>, src: FrameRef<'_>) {
    for (d, s) in [
        (&mut *dst.r, src.r),
        (&mut *dst.g, src.g),
        (&mut *dst.b, src.b),
        (&mut *dst.w, src.w),
        (&mut *dst.a, src.a),
    ] {
        let n = d.len().min(s.len());
        d[..n].copy_from_slice(&s[..n]);
    }
}

/// Scales colour planes (R, G, B, W) by `k` in place (master intensity, brightness). RT-safe.
pub fn scale(dst: &mut FrameMut<'_>, k: f32) {
    for p in [&mut *dst.r, &mut *dst.g, &mut *dst.b, &mut *dst.w] {
        for x in p.iter_mut() {
            *x *= k;
        }
    }
}

/// 05 §5.5 golden destination `(R, G, B, W, α)` (opaque).
pub const GOLDEN_DST: [f32; 5] = [0.2, 0.4, 0.6, 0.0, 1.0];
/// 05 §5.5 golden source (pre-gain, opaque).
pub const GOLDEN_SRC: [f32; 5] = [1.0, 0.0, 0.5, 0.0, 1.0];
/// 05 §5.5 golden opacity (intensity is 1).
pub const GOLDEN_OPACITY: f32 = 0.5;

const fn mask_golden(k: f32) -> [f32; 5] {
    [0.2 * k, 0.4 * k, 0.6 * k, 0.0, k]
}

/// 05 §5.5 golden results of [`GOLDEN_SRC`] blended onto [`GOLDEN_DST`] at [`GOLDEN_OPACITY`],
/// one row per mode in slot order (CPU tolerance 1e-5, GPU f16 2e-3; 05 §19.1).
///
/// Derivations beyond the 05 table (`s' = (0.5, 0, 0.25)`, `s'a = 0.5`, `C = 0.5·B + 0.5·D`):
/// * Overlay: `B = (2·1·0.2, 2·0·0.4, 1 − 2·0.5·0.4) = (0.4, 0, 0.6)` → (0.30, 0.20, 0.60);
/// * SoftLight: R: `S = 1`, `D = 0.2 ≤ ¼`: `E = ((16·0.2 − 12)·0.2 + 4)·0.2 = 0.448`,
///   `B = 0.448`; G: `B = 0.4 − 0.4·0.6 = 0.16`; B: `B = 0.6` → (0.324, 0.28, 0.60);
/// * HardLight: `B = (1, 0, 2·0.5·0.6) = (1, 0, 0.6)` → (0.60, 0.20, 0.60);
/// * Exclusion: `B = (0.8, 0.4, 0.5)` → (0.50, 0.40, 0.55);
/// * Mask: `m = 0.2126 + 0.0722·0.5 = 0.2487`, `k = 0.5 + 0.5·m = 0.62435`, `C = d·k`, `A = k`;
/// * InverseMask: `k = 0.5 + 0.5·(1 − m) = 0.87565`; AlphaMask: `m = 1`, `k = 1`;
/// * Ltp: `s'a > 0`, equal to Normal.
pub const GOLDEN_CASES: [(BlendMode, [f32; 5]); 17] = [
    (BlendMode::Normal, [0.60, 0.20, 0.55, 0.0, 1.0]),
    (BlendMode::Add, [0.70, 0.40, 0.85, 0.0, 1.0]),
    (BlendMode::Multiply, [0.20, 0.20, 0.45, 0.0, 1.0]),
    (BlendMode::Screen, [0.60, 0.40, 0.70, 0.0, 1.0]),
    (BlendMode::Max, [0.60, 0.40, 0.60, 0.0, 1.0]),
    (BlendMode::Min, [0.20, 0.20, 0.55, 0.0, 1.0]),
    (BlendMode::Subtract, [0.00, 0.40, 0.35, 0.0, 1.0]),
    (BlendMode::Difference, [0.50, 0.40, 0.35, 0.0, 1.0]),
    (BlendMode::Overlay, [0.30, 0.20, 0.60, 0.0, 1.0]),
    (BlendMode::SoftLight, [0.324, 0.28, 0.60, 0.0, 1.0]),
    (BlendMode::HardLight, [0.60, 0.20, 0.60, 0.0, 1.0]),
    (BlendMode::Exclusion, [0.50, 0.40, 0.55, 0.0, 1.0]),
    (BlendMode::Mask, mask_golden(0.62435)),
    (BlendMode::InverseMask, mask_golden(0.87565)),
    (BlendMode::AlphaMask, mask_golden(1.0)),
    (BlendMode::Htp, [0.50, 0.40, 0.60, 0.0, 1.0]),
    (BlendMode::Ltp, [0.60, 0.20, 0.55, 0.0, 1.0]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_alloc_and_views() {
        let mut f = Frame::new(100);
        assert_eq!(f.len(), 100);
        assert_eq!(f.view().r.len(), 100);
        {
            let mut v = f.view_mut();
            v.set(3, [1.0, 0.5, 0.25, 0.0, 1.0]);
            scale(&mut v, 2.0);
        }
        assert_eq!(f.view().g[3], 1.0);
        assert_eq!(f.view().a[3], 1.0);
        f.clear();
        assert_eq!(f.view().r[3], 0.0);
    }

    fn px(c: [f32; 5]) -> Frame {
        let mut f = Frame::new(1);
        f.view_mut().set(0, c);
        f
    }

    fn get(f: &Frame) -> [f32; 5] {
        let v = f.view();
        [v.r[0], v.g[0], v.b[0], v.w[0], v.a[0]]
    }

    fn close(a: [f32; 5], b: [f32; 5]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1.0e-5)
    }

    /// 05 §5.5 golden values: d = (0.2, 0.4, 0.6, W 0, α 1), s = (1, 0, 0.5, W 0, α 1),
    /// opacity 0.5, intensity 1.
    #[test]
    fn golden_values() {
        let cases = [
            (BlendMode::Normal, [0.60, 0.20, 0.55, 0.0, 1.0]),
            (BlendMode::Add, [0.70, 0.40, 0.85, 0.0, 1.0]),
            (BlendMode::Max, [0.60, 0.40, 0.60, 0.0, 1.0]),
            (BlendMode::Multiply, [0.20, 0.20, 0.45, 0.0, 1.0]),
            (BlendMode::Screen, [0.60, 0.40, 0.70, 0.0, 1.0]),
        ];
        let src = px([1.0, 0.0, 0.5, 0.0, 1.0]);
        for (mode, want) in cases {
            let mut dst = px([0.2, 0.4, 0.6, 0.0, 1.0]);
            blend(mode, &mut dst.view_mut(), src.view(), 0.5, 1.0);
            assert!(
                close(get(&dst), want),
                "{mode:?}: {:?} != {want:?}",
                get(&dst)
            );
        }
    }

    /// 05 §5.5 golden values for every mode ([`GOLDEN_CASES`]).
    #[test]
    fn golden_values_all_modes() {
        let (d, s) = (GOLDEN_DST, GOLDEN_SRC);
        for (mode, want) in GOLDEN_CASES {
            let mut dst = px(d);
            blend(mode, &mut dst.view_mut(), px(s).view(), GOLDEN_OPACITY, 1.0);
            assert!(
                close(get(&dst), want),
                "{mode:?}: {:?} != {want:?}",
                get(&dst)
            );
            assert!(
                close(blend_pixel(mode, d, s, GOLDEN_OPACITY, 1.0), want),
                "{mode:?} scalar"
            );
        }
        for (i, (mode, _)) in GOLDEN_CASES.iter().enumerate() {
            assert_eq!(BlendMode::ALL[i], *mode, "golden rows are in slot order");
        }
    }

    #[test]
    fn opacity_zero_is_identity_for_every_mode() {
        let d = [0.2, 0.4, 0.6, 0.1, 0.8];
        let s = [0.9, 0.3, 0.1, 0.2, 0.9];
        for mode in BlendMode::ALL {
            let got = blend_pixel(mode, d, s, 0.0, 1.0);
            assert!(close(got, d), "{mode:?}: {got:?}");
        }
    }

    #[test]
    fn transparent_source_is_identity_and_opaque_normal_replaces() {
        let d = [0.2, 0.4, 0.6, 0.1, 1.0];
        for mode in [
            BlendMode::Normal,
            BlendMode::Add,
            BlendMode::Multiply,
            BlendMode::Screen,
            BlendMode::Max,
        ] {
            let mut dst = px(d);
            blend(mode, &mut dst.view_mut(), Frame::new(1).view(), 1.0, 1.0);
            assert!(close(get(&dst), d), "{mode:?}");
        }
        let mut dst = px(d);
        blend(
            BlendMode::Normal,
            &mut dst.view_mut(),
            px([0.3, 0.2, 0.1, 0.0, 1.0]).view(),
            1.0,
            1.0,
        );
        assert!(close(get(&dst), [0.3, 0.2, 0.1, 0.0, 1.0]));
        // Onto transparent black every mode yields the (scaled) source.
        for mode in [
            BlendMode::Add,
            BlendMode::Multiply,
            BlendMode::Screen,
            BlendMode::Max,
        ] {
            let mut dst = Frame::new(1);
            blend(
                mode,
                &mut dst.view_mut(),
                px([0.5, 0.25, 0.0, 0.0, 0.5]).view(),
                1.0,
                2.0,
            );
            assert!(
                close(get(&dst), [1.0, 0.5, 0.0, 0.0, 0.5]),
                "{mode:?}: {:?}",
                get(&dst)
            );
        }
    }

    #[test]
    fn screen_is_hdr_safe() {
        let mut dst = px([2.0, 0.5, 0.0, 0.0, 1.0]);
        blend(
            BlendMode::Screen,
            &mut dst.view_mut(),
            px([0.5, 3.0, 0.0, 0.0, 1.0]).view(),
            1.0,
            1.0,
        );
        let r = get(&dst);
        // B = 1 + 0.5 − 0.5 + max(0, 1) = 2 ; B = 1 + 0.5 − 0.5 + max(2, 0) = 3.
        assert!(close(r, [2.0, 3.0, 0.0, 0.0, 1.0]), "{r:?}");
    }

    #[test]
    fn parallel_split_matches_sequential() {
        let n = PAR_BLEND_MIN * 2 + 77;
        let mk = |k: f32| {
            let mut f = Frame::new(n);
            let mut v = f.view_mut();
            for i in 0..n {
                let x = ((i as f32) * k).sin().abs();
                v.set(i, [x, 1.0 - x, x * 0.5, 0.1, 0.25 + 0.5 * x]);
            }
            f
        };
        let src = mk(0.37);
        let mut seq = mk(0.11);
        let mut par = seq.clone();
        blend(BlendMode::Screen, &mut seq.view_mut(), src.view(), 0.7, 1.3);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .expect("pool");
        pool.install(|| blend(BlendMode::Screen, &mut par.view_mut(), src.view(), 0.7, 1.3));
        assert_eq!(seq.view().r, par.view().r);
        assert_eq!(seq.view().a, par.view().a);
    }

    #[test]
    fn hdr_values_stay_finite_and_non_negative() {
        let vals = [0.0f32, 1.0e-7, 0.5, 1.0, 4.0, 64.0];
        for mode in BlendMode::ALL {
            for &a in &vals {
                for &b in &vals {
                    for &al in &[0.0f32, 1.0e-7, 0.5, 1.0] {
                        let d = [a, b, a, b, al];
                        let s = [b * al, a * al, b * al, a * al, al];
                        let out = blend_pixel(mode, d, s, 0.7, 4.0);
                        assert!(
                            out.iter().all(|x| x.is_finite() && *x >= 0.0),
                            "{mode:?} {d:?} {s:?} → {out:?}"
                        );
                        assert!(out[4] <= 1.0 + 1e-6, "{mode:?} α {out:?}");
                    }
                }
            }
        }
    }
}
