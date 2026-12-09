//! Strip and master meters (05 §6.4). Without the 09 D7 limiter there is no `LimiterMeter`; the
//! master reports pre-/post-epilogue values. CPU: one reduction over the strip's pre-gain source
//! scaled by the colour gain (luminance is linear, so `meter(s·k) = k·meter(s)` exactly); GPU:
//! workgroup partial sums into a meter buffer read back through a `lux_render::gpu::ReadbackRing`.
//!
//! **Owner:** mixer agent.

use lux_core::rt::PsuMeter;
use lux_graph::FrameRef;
use lux_render::blend::luma;

/// One strip's meter (05 §6.4). `color_avg` is linear RGB (f32 here; f16 on the wire).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct StripMeter {
    /// Mean luminance of the post-gain frame (premultiplied colour, `luma` with W).
    pub mean: f32,
    /// Peak luminance.
    pub peak: f32,
    /// Average colour (drives Studio chip glow).
    pub color_avg: [f32; 3],
}

impl StripMeter {
    /// The meter of `f` (RT-safe). Sums run per 256-pixel block in f32 and across blocks in
    /// f64, so large frames keep full precision. An empty frame meters zero.
    #[must_use]
    pub fn measure(f: FrameRef<'_>) -> Self {
        const BLOCK: usize = 256;
        let n = f.r.len().min(f.g.len()).min(f.b.len()).min(f.w.len());
        if n == 0 {
            return Self::default();
        }
        let (mut sum, mut sr, mut sg, mut sb) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut peak = 0.0f32;
        let mut start = 0;
        while start < n {
            let end = (start + BLOCK).min(n);
            let (mut bl, mut br, mut bg, mut bb) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for i in start..end {
                let l = luma(f.r[i], f.g[i], f.b[i], f.w[i]);
                bl += l;
                peak = peak.max(l);
                br += f.r[i];
                bg += f.g[i];
                bb += f.b[i];
            }
            sum += f64::from(bl);
            sr += f64::from(br);
            sg += f64::from(bg);
            sb += f64::from(bb);
            start = end;
        }
        let inv = 1.0 / n as f64;
        Self {
            mean: (sum * inv) as f32,
            peak,
            color_avg: [(sr * inv) as f32, (sg * inv) as f32, (sb * inv) as f32],
        }
    }

    /// This meter scaled by a colour gain `k ≥ 0`.
    #[must_use]
    pub fn scaled(self, k: f32) -> Self {
        Self {
            mean: self.mean * k,
            peak: self.peak * k,
            color_avg: self.color_avg.map(|c| c * k),
        }
    }
}

/// All meters of an epoch (preallocated; published through the Readback snapshot).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeterBlock {
    /// Per strip, program strip order (silent or skipped strips meter zero).
    pub strips: Box<[StripMeter]>,
    /// Master before the epilogue (after the master inserts).
    pub master_pre: StripMeter,
    /// Master after the epilogue (grand master, fade, flash, sanitize).
    pub master_post: StripMeter,
    /// Power meters (04 §6.5), filled by the colour pass, not the mixer: one per PSU of the
    /// output plan in `power[..power_len]` (the readback preallocates the capacity; the
    /// mixer's own block has none).
    pub power: Box<[PsuMeter]>,
    /// Valid entries of `power`.
    pub power_len: usize,
}

impl MeterBlock {
    /// Preallocate for `strips` strips (compile side).
    #[must_use]
    pub fn new(strips: usize) -> Self {
        Self {
            strips: vec![StripMeter::default(); strips].into_boxed_slice(),
            ..Self::default()
        }
    }

    /// Zero every meter (RT-safe).
    pub fn reset(&mut self) {
        self.strips.fill(StripMeter::default());
        self.master_pre = StripMeter::default();
        self.master_post = StripMeter::default();
        self.power_len = 0;
    }

    /// The valid power meters.
    #[must_use]
    pub fn power(&self) -> &[PsuMeter] {
        &self.power[..self.power_len.min(self.power.len())]
    }

    /// Copy `other` into `self` without allocating when the strip counts match (otherwise
    /// only the common prefix is copied).
    pub fn copy_from(&mut self, other: &Self) {
        let n = self.strips.len().min(other.strips.len());
        self.strips[..n].copy_from_slice(&other.strips[..n]);
        self.master_pre = other.master_pre;
        self.master_post = other.master_post;
    }
}

#[cfg(test)]
mod tests {
    use lux_render::Frame;

    use super::*;

    #[test]
    fn measure_mean_peak_and_colour() {
        let mut f = Frame::new(4);
        {
            let mut v = f.view_mut();
            v.set(0, [1.0, 0.0, 0.0, 0.0, 1.0]);
            v.set(1, [0.0, 1.0, 0.0, 0.0, 1.0]);
            v.set(2, [0.0, 0.0, 0.0, 1.0, 1.0]);
        }
        let m = StripMeter::measure(f.view());
        let want_mean = (0.2126 + 0.7152 + 1.0) / 4.0;
        assert!((m.mean - want_mean).abs() < 1e-6, "{m:?}");
        assert!((m.peak - 1.0).abs() < 1e-6);
        assert_eq!(m.color_avg, [0.25, 0.25, 0.0]);
        let s = m.scaled(2.0);
        assert!((s.mean - 2.0 * want_mean).abs() < 1e-6);
        assert_eq!(
            StripMeter::measure(Frame::new(0).view()),
            StripMeter::default()
        );
    }

    #[test]
    fn large_frames_keep_precision() {
        let n = 1 << 20;
        let mut f = Frame::new(n);
        {
            let mut v = f.view_mut();
            for i in 0..n {
                v.set(i, [0.1, 0.1, 0.1, 0.0, 1.0]);
            }
        }
        let m = StripMeter::measure(f.view());
        assert!((m.mean - 0.1).abs() < 1e-6, "{m:?}");
        assert!((m.color_avg[0] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn block_copy_and_reset() {
        let mut a = MeterBlock::new(2);
        let mut b = MeterBlock::new(2);
        b.strips[1].peak = 3.0;
        b.master_post.mean = 1.0;
        a.copy_from(&b);
        assert_eq!(a, b);
        a.reset();
        assert_eq!(a, MeterBlock::new(2));
    }
}
