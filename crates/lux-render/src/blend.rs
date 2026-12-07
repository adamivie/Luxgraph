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
/// `gain` scaling colour (intensity) and `opacity` scaling colour and α (02 §5.5 formulas, golden
/// values in its tests). Both views must have equal length (extra pixels of the longer view are
/// left untouched). RT-safe, no allocation; splits work across the current rayon pool for large
/// frames when called from one of its threads.
///
/// All modes are the W3C compositing separable forms in premultiplied linear light, with W
/// treated as a fourth colour channel and α = `sa + da·(1 − sa)`:
/// * Normal `C = s + d·(1 − sa)`;
/// * Add `C = d + s`;
/// * Multiply `C = s·d + s·(1 − da) + d·(1 − sa)`;
/// * Screen `C = sa·da·B(S, D) + s·(1 − da) + d·(1 − sa)` on straight colours `S`, `D` with the
///   HDR-safe split `B = S₁ + D₁ − S₁·D₁ + max(S − S₁, D − D₁)`, `X₁ = min(X, 1)`;
/// * Max `C = max(s·da, d·sa) + s·(1 − da) + d·(1 − sa)`.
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

#[inline(always)]
fn straight(c: f32, a: f32) -> f32 {
    c / a.max(1.0e-6)
}

#[inline(always)]
fn screen_b(s: f32, d: f32) -> f32 {
    let (s1, d1) = (s.min(1.0), d.min(1.0));
    s1 + d1 - s1 * d1 + (s - s1).max(d - d1)
}

/// Per-channel kernel of one mode: `(s, d, sa, da) → C`.
#[inline(always)]
fn mode_fn(mode: BlendMode) -> fn(f32, f32, f32, f32) -> f32 {
    match mode {
        BlendMode::Add => |s, d, _, _| d + s,
        BlendMode::Multiply => |s, d, sa, da| s * d + s * (1.0 - da) + d * (1.0 - sa),
        BlendMode::Screen => |s, d, sa, da| {
            sa * da * screen_b(straight(s, sa), straight(d, da)) + s * (1.0 - da) + d * (1.0 - sa)
        },
        BlendMode::Max => |s, d, sa, da| (s * da).max(d * sa) + s * (1.0 - da) + d * (1.0 - sa),
        // Normal and any later mode not implemented in M0.
        _ => |s, d, sa, _| s + d * (1.0 - sa),
    }
}

fn blend_range(mode: BlendMode, d: Planes<'_>, s: FrameRef<'_>, o: f32, g: f32) {
    let f = mode_fn(mode);
    let k = o * g;
    let n = d.r.len();
    for i in 0..n {
        let sa = s.a[i] * o;
        let da = d.a[i];
        d.r[i] = f(s.r[i] * k, d.r[i], sa, da);
        d.g[i] = f(s.g[i] * k, d.g[i], sa, da);
        d.b[i] = f(s.b[i] * k, d.b[i], sa, da);
        d.w[i] = f(s.w[i] * k, d.w[i], sa, da);
        d.a[i] = sa + da * (1.0 - sa);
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
}
