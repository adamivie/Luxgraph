//! The `Texture` port type on the CPU backend (02 §3.4, §3.6) and the CPU reference of the
//! texture converters (`Project`, `FieldToTex`, `TexAsField`). The GPU path stores textures as
//! `rgba16float` (`gpu::arena::GpuResource::Texture`) and runs the WGSL lowering of the same
//! converters; GPU/CPU parity tests compare both against these functions (f16 tolerance 2e-3).
//!
//! **Conventions** (shared with the WGSL lowering, `lux_graph::wgsl`):
//! * UV `(0, 0)` is the top-left texel corner, `(1, 1)` the bottom-right one; texel `(x, y)`
//!   has its centre at `((x + ½) / w, (y + ½) / h)`.
//! * Sampling is bilinear with clamp-to-edge addressing (WGSL `textureSampleLevel` with a
//!   linear, clamp-to-edge sampler).
//! * Mip level `k` is the 2×2 box downsample of level `k − 1` (sizes `max(1, ⌊size/2⌋)`);
//!   [`CpuImage::sample_level`] blends the two nearest levels linearly (trilinear).
//! * Values are premultiplied linear RGBA.
//!
//! Everything here is allocation-free once the image exists, except [`CpuImage::new`] and
//! [`CpuImage::build_mips`] (compile side or after a `FieldToTex` write).
//!
//! **Owner:** graph agent.

use lux_graph::context::FrameMut;

/// Maximum mip levels kept (a 32 768² texture has 16 levels).
pub const MAX_MIPS: usize = 16;

/// One mip level: premultiplied RGBA f32 planes.
#[derive(Clone, Debug, PartialEq)]
struct Level {
    w: u32,
    h: u32,
    planes: [Box<[f32]>; 4],
}

impl Level {
    fn new(w: u32, h: u32) -> Self {
        let n = (w as usize) * (h as usize);
        let plane = || vec![0.0_f32; n].into_boxed_slice();
        Self {
            w,
            h,
            planes: [plane(), plane(), plane(), plane()],
        }
    }
}

/// 2×2 box downsample of a `sw × sh` source into `dst` (edge texels clamp). No allocation.
fn downsample_into(sw: u32, sh: u32, src: &[Box<[f32]>; 4], dst: &mut Level) {
    let (sw, sh) = (sw as usize, sh as usize);
    let (dw, dh) = (dst.w as usize, dst.h as usize);
    for (sp, dp) in src.iter().zip(dst.planes.iter_mut()) {
        for y in 0..dh {
            let y0 = (2 * y).min(sh.saturating_sub(1));
            let y1 = (2 * y + 1).min(sh.saturating_sub(1));
            for x in 0..dw {
                let x0 = (2 * x).min(sw.saturating_sub(1));
                let x1 = (2 * x + 1).min(sw.saturating_sub(1));
                let at = |xx: usize, yy: usize| sp.get(yy * sw + xx).copied().unwrap_or(0.0);
                if let Some(d) = dp.get_mut(y * dw + x) {
                    *d = 0.25 * (at(x0, y0) + at(x1, y0) + at(x0, y1) + at(x1, y1));
                }
            }
        }
    }
}

/// CPU texture: premultiplied linear RGBA f32 planes, row-major, origin top-left.
#[derive(Clone, Debug, PartialEq)]
pub struct CpuImage {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// Planes R, G, B, A (`w·h` each) of mip level 0.
    pub planes: [Box<[f32]>; 4],
    /// Mip levels 1.. (empty until [`CpuImage::build_mips`]).
    mips: Vec<Level>,
}

impl CpuImage {
    /// Transparent black image (compile/Worker side).
    #[must_use]
    pub fn new(w: u32, h: u32) -> Self {
        let n = (w as usize) * (h as usize);
        let plane = || vec![0.0_f32; n].into_boxed_slice();
        Self {
            w,
            h,
            planes: [plane(), plane(), plane(), plane()],
            mips: Vec::new(),
        }
    }

    /// Allocates the mip chain storage (compile side) so [`CpuImage::update_mips`] is
    /// allocation-free afterwards.
    pub fn build_mips(&mut self) {
        let mut levels = Vec::new();
        let (mut w, mut h) = (self.w, self.h);
        while (w > 1 || h > 1) && levels.len() + 1 < MAX_MIPS {
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            levels.push(Level::new(w, h));
        }
        self.mips = levels;
        self.update_mips();
    }

    /// Recomputes the allocated mip levels from level 0 (RT-safe: no allocation).
    pub fn update_mips(&mut self) {
        for k in 0..self.mips.len() {
            if k == 0 {
                if let Some(dst) = self.mips.first_mut() {
                    downsample_into(self.w, self.h, &self.planes, dst);
                }
            } else {
                let (done, rest) = self.mips.split_at_mut(k);
                if let (Some(src), Some(dst)) = (done.last(), rest.first_mut()) {
                    downsample_into(src.w, src.h, &src.planes, dst);
                }
            }
        }
    }

    /// Number of mip levels including level 0.
    #[must_use]
    pub fn levels(&self) -> usize {
        1 + self.mips.len()
    }

    /// Level `k` (0 = full resolution) as `(w, h, planes)`; `None` past the last level.
    #[must_use]
    pub fn level(&self, k: usize) -> Option<(u32, u32, &[Box<[f32]>; 4])> {
        if k == 0 {
            Some((self.w, self.h, &self.planes))
        } else {
            self.mips.get(k - 1).map(|l| (l.w, l.h, &l.planes))
        }
    }

    #[inline]
    fn level_sample(&self, k: usize, u: f32, v: f32) -> [f32; 4] {
        if k == 0 {
            sample_planes(self.w, self.h, &self.planes, u, v)
        } else {
            self.mips
                .get(k - 1)
                .map_or([0.0; 4], |l| sample_planes(l.w, l.h, &l.planes, u, v))
        }
    }

    /// Bilinear sample at UV (`[0,1]²`, clamp-to-edge), premultiplied RGBA.
    #[must_use]
    pub fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        self.level_sample(0, u, v)
    }

    /// Trilinear sample at UV and mip level `lod` (clamped to the available levels).
    #[must_use]
    pub fn sample_level(&self, u: f32, v: f32, lod: f32) -> [f32; 4] {
        let max = (self.levels() - 1) as f32;
        let lod = if lod.is_finite() {
            lod.clamp(0.0, max)
        } else {
            0.0
        };
        let k0 = lod.floor();
        let t = lod - k0;
        let a = self.level_sample(k0 as usize, u, v);
        if t <= 0.0 {
            return a;
        }
        let b = self.level_sample(k0 as usize + 1, u, v);
        [0, 1, 2, 3].map(|c| a[c] + (b[c] - a[c]) * t)
    }

    /// Clears to transparent black (RT-safe).
    pub fn clear(&mut self) {
        for p in &mut self.planes {
            p.fill(0.0);
        }
        for l in &mut self.mips {
            for p in &mut l.planes {
                p.fill(0.0);
            }
        }
    }
}

/// Bilinear sample of four planes (`w·h`), clamp-to-edge. Shared by every level.
#[must_use]
pub fn sample_planes(w: u32, h: u32, planes: &[Box<[f32]>; 4], u: f32, v: f32) -> [f32; 4] {
    if w == 0 || h == 0 {
        return [0.0; 4];
    }
    let u = if u.is_finite() { u } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let x = u * w as f32 - 0.5;
    let y = v * h as f32 - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let clampx = |x: f32| (x.max(0.0) as usize).min(w as usize - 1);
    let clampy = |y: f32| (y.max(0.0) as usize).min(h as usize - 1);
    let (xa, xb) = (clampx(x0), clampx(x0 + 1.0));
    let (ya, yb) = (clampy(y0), clampy(y0 + 1.0));
    let row = w as usize;
    let mut out = [0.0_f32; 4];
    for (c, o) in out.iter_mut().enumerate() {
        let p = &planes[c];
        let at = |x: usize, y: usize| p.get(y * row + x).copied().unwrap_or(0.0);
        let top = at(xa, ya) + (at(xb, ya) - at(xa, ya)) * fx;
        let bot = at(xa, yb) + (at(xb, yb) - at(xa, yb)) * fx;
        *o = top + (bot - top) * fy;
    }
    out
}

/// `Project`: sample `src` at each pixel's UV (from the PixelTable UV column) into `dst`
/// (RGB from the texture, W = 0, α from the texture).
pub fn project(src: &CpuImage, uv: (&[f32], &[f32]), dst: &mut FrameMut<'_>) {
    let n = dst.len();
    for i in 0..n {
        let u = uv.0.get(i).copied().unwrap_or(0.0);
        let v = uv.1.get(i).copied().unwrap_or(0.0);
        let s = src.sample(u, v);
        dst.set(i, [s[0], s[1], s[2], 0.0, s[3]]);
    }
}

/// `FieldToTex`: evaluate a field on the texel-centre grid of `dst` (callback gives RGBA at
/// UV), then refresh the mip chain if one is allocated.
pub fn field_to_tex(dst: &mut CpuImage, f: &mut dyn FnMut(f32, f32) -> [f32; 4]) {
    let (w, h) = (dst.w as usize, dst.h as usize);
    for y in 0..h {
        let v = (y as f32 + 0.5) / h as f32;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let c = f(u, v);
            for (k, plane) in dst.planes.iter_mut().enumerate() {
                if let Some(t) = plane.get_mut(y * w + x) {
                    *t = c[k];
                }
            }
        }
    }
    dst.update_mips();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u32, h: u32) -> CpuImage {
        let mut img = CpuImage::new(w, h);
        field_to_tex(&mut img, &mut |u, v| [u, v, 0.5, 1.0]);
        img
    }

    #[test]
    fn texel_centres_roundtrip() {
        let img = ramp(8, 4);
        for y in 0..4 {
            for x in 0..8 {
                let (u, v) = ((x as f32 + 0.5) / 8.0, (y as f32 + 0.5) / 4.0);
                let s = img.sample(u, v);
                assert!((s[0] - u).abs() < 1e-6 && (s[1] - v).abs() < 1e-6, "{s:?}");
                assert!((s[3] - 1.0).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn bilinear_is_linear_between_centres_and_clamps() {
        let img = ramp(4, 4);
        // Between texel centres a linear ramp is reproduced exactly.
        let s = img.sample(0.5, 0.5);
        assert!((s[0] - 0.5).abs() < 1e-6 && (s[1] - 0.5).abs() < 1e-6);
        // Clamp to edge outside [0, 1].
        assert_eq!(img.sample(-3.0, 0.375), img.sample(0.0, 0.375));
        assert_eq!(img.sample(7.0, 0.375), img.sample(1.0, 0.375));
        assert_eq!(img.sample(f32::NAN, 0.375), img.sample(0.0, 0.375));
        assert_eq!(CpuImage::new(0, 0).sample(0.5, 0.5), [0.0; 4]);
    }

    #[test]
    fn mips_average_and_trilinear() {
        let mut img = CpuImage::new(4, 4);
        field_to_tex(&mut img, &mut |u, _| {
            if u < 0.5 { [1.0; 4] } else { [0.0; 4] }
        });
        img.build_mips();
        assert_eq!(img.levels(), 3);
        // The 1×1 level is the mean.
        let top = img.sample_level(0.3, 0.7, 2.0);
        assert!((top[0] - 0.5).abs() < 1e-6, "{top:?}");
        // Half-way between level 0 and 1 is the average of both samples.
        let a = img.sample_level(0.1, 0.1, 0.0);
        let b = img.sample_level(0.1, 0.1, 1.0);
        let m = img.sample_level(0.1, 0.1, 0.5);
        assert!((m[0] - 0.5 * (a[0] + b[0])).abs() < 1e-6);
        // Out-of-range LOD clamps.
        assert_eq!(img.sample_level(0.1, 0.1, 99.0), top);
        img.clear();
        assert_eq!(img.sample_level(0.1, 0.1, 1.0), [0.0; 4]);
    }

    #[test]
    fn project_writes_every_pixel() {
        let img = ramp(2, 2);
        let mut fr = lux_core::AlignedBuf::filled(3, 9.0_f32);
        let mut fg = lux_core::AlignedBuf::filled(3, 9.0_f32);
        let mut fb = lux_core::AlignedBuf::filled(3, 9.0_f32);
        let mut fw = lux_core::AlignedBuf::filled(3, 9.0_f32);
        let mut fa = lux_core::AlignedBuf::filled(3, 9.0_f32);
        let mut dst = FrameMut {
            r: &mut fr[..3],
            g: &mut fg[..3],
            b: &mut fb[..3],
            w: &mut fw[..3],
            a: &mut fa[..3],
        };
        project(&img, (&[0.25, 0.75, 0.5], &[0.25, 0.75, 0.5]), &mut dst);
        assert!((dst.r[0] - 0.25).abs() < 1e-6 && (dst.r[1] - 0.75).abs() < 1e-6);
        assert!(dst.w.iter().all(|&w| w == 0.0));
        assert!(dst.a.iter().all(|&a| (a - 1.0).abs() < 1e-6));
    }
}
