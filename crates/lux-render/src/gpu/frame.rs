//! GPU frame: `rgbw: array<vec2<u32>>` (pack2x16float) + `alpha: array<f32>` (02 §7.4 ABI,
//! `lux_graph::wgsl::abi`). Converting to/from [`crate::Frame`] is test/debug and preview only,
//! except [`GpuFrame::upload`], which `PlanStep::Upload` uses on Render: it writes straight into
//! wgpu's staging memory and allocates nothing in our code.
//!
//! Pixel `i` occupies `rgbw[i] = (pack2x16float(r, g), pack2x16float(b, w))` and `alpha[i]`.
//! The f16 conversion here rounds to nearest-even, like the GPU's `pack2x16float` on every
//! adapter we test; parity tests use the f16 tolerance (2e-3) anyway.

use lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
use lux_graph::{FrameMut, FrameRef};

use super::rt::driver;
use super::scope::GpuValidationError;
use crate::blend::Frame;

/// Bytes of the packed RGBW plane per pixel.
pub const RGBW_BYTES_PER_PIXEL: u64 = 8;
/// Bytes of the α plane per pixel.
pub const ALPHA_BYTES_PER_PIXEL: u64 = 4;

/// IEEE 754 binary32 → binary16 bits, round to nearest even; overflow → ±∞, NaN preserved.
#[must_use]
pub fn f32_to_f16_bits(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x007f_ffff;
    if exp == 0xff {
        let nan = if man != 0 { 0x0200 } else { 0 };
        return sign | 0x7c00 | nan;
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x0080_0000;
        let shift = (14 - e) as u32;
        let half = m >> shift;
        let rem = m & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        let rounded = if rem > halfway || (rem == halfway && half & 1 == 1) {
            half + 1
        } else {
            half
        };
        return sign | rounded as u16;
    }
    let half = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    // A carry out of the mantissa correctly bumps the exponent (up to ∞).
    let rounded = if rem > 0x1000 || (rem == 0x1000 && half & 1 == 1) {
        half + 1
    } else {
        half
    };
    sign | rounded as u16
}

/// IEEE 754 binary16 bits → binary32 (exact).
#[must_use]
pub fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from((h >> 10) & 0x1f);
    let man = u32::from(h & 0x03ff);
    let bits = match (exp, man) {
        (0, 0) => sign,
        (0, _) => {
            // Subnormal: value = man · 2^-24 with the top set bit at p = 31 - lz. Shift it to
            // the implicit position (bit 10): s = 10 - p; exponent 2^(p - 24).
            let s = man.leading_zeros() - 21;
            let man = (man << s) & 0x03ff;
            let exp = 113 - s;
            sign | (exp << 23) | (man << 13)
        }
        (0x1f, 0) => sign | 0x7f80_0000,
        (0x1f, _) => sign | 0x7fc0_0000 | (man << 13),
        _ => sign | ((exp + 127 - 15) << 23) | (man << 13),
    };
    f32::from_bits(bits)
}

/// The GPU frame pack, `lux_pack2(vec2(a, b))` of `lux_graph::wgsl::pack`: a finite value
/// beyond the f16 range saturates to ±65504, then `pack2x16float` rounds to nearest even.
#[inline]
#[must_use]
pub fn pack_f16x2(a: f32, b: f32) -> u32 {
    use lux_graph::wgsl::pack::sat16;
    u32::from(f32_to_f16_bits(sat16(a))) | (u32::from(f32_to_f16_bits(sat16(b))) << 16)
}

/// WGSL `unpack2x16float(v)`.
#[inline]
#[must_use]
pub fn unpack2x16float(v: u32) -> (f32, f32) {
    (
        f16_bits_to_f32((v & 0xffff) as u16),
        f16_bits_to_f32((v >> 16) as u16),
    )
}

/// Packed bytes of pixel `i` of `src` (`rgbw` word pair, little-endian).
#[inline]
fn rgbw_bytes(src: &FrameRef<'_>, i: usize) -> [u8; 8] {
    let lo = pack_f16x2(src.r[i], src.g[i]).to_le_bytes();
    let hi = pack_f16x2(src.b[i], src.w[i]).to_le_bytes();
    [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]]
}

/// Unpacks a frame image (`rgbw` plane bytes followed by `alpha` plane bytes, as written by
/// [`super::ReadbackRing::issue_frame`]) into `dst`. Pixels beyond either length are left
/// untouched. RT-safe.
pub fn unpack_frame(bytes: &[u8], len: usize, dst: &mut FrameMut<'_>) {
    let n = len.min(dst.len());
    let rgbw_len = len * RGBW_BYTES_PER_PIXEL as usize;
    let (rgbw, alpha) = bytes.split_at(rgbw_len.min(bytes.len()));
    for (i, px) in rgbw.as_chunks::<8>().0.iter().take(n).enumerate() {
        let [r0, r1, r2, r3, b0, b1, b2, b3] = *px;
        let (r, g) = unpack2x16float(u32::from_le_bytes([r0, r1, r2, r3]));
        let (b, w) = unpack2x16float(u32::from_le_bytes([b0, b1, b2, b3]));
        dst.r[i] = r;
        dst.g[i] = g;
        dst.b[i] = b;
        dst.w[i] = w;
    }
    for (i, a) in alpha.as_chunks::<4>().0.iter().take(n).enumerate() {
        dst.a[i] = f32::from_le_bytes(*a);
    }
}

/// One N-pixel frame on the GPU.
#[derive(Debug)]
pub struct GpuFrame {
    /// Packed RGBW.
    pub rgbw: wgpu::Buffer,
    /// α plane.
    pub alpha: wgpu::Buffer,
    /// Pixel count.
    pub len: u32,
}

impl GpuFrame {
    /// Usages of both planes: kernel I/O, uploads, clears and readback copies.
    pub const USAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
        .union(wgpu::BufferUsages::COPY_SRC)
        .union(wgpu::BufferUsages::COPY_DST);

    /// Allocate (compile time). Zero-pixel frames get one pixel of storage (wgpu forbids
    /// zero-sized bindings); `len` stays 0.
    #[must_use]
    pub fn new(device: &wgpu::Device, len: u32) -> Self {
        let n = u64::from(len.max(1));
        let rgbw = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.frame.rgbw"),
            size: n * RGBW_BYTES_PER_PIXEL,
            usage: Self::USAGE,
            mapped_at_creation: false,
        });
        let alpha = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.frame.alpha"),
            size: n * ALPHA_BYTES_PER_PIXEL,
            usage: Self::USAGE,
            mapped_at_creation: false,
        });
        Self { rgbw, alpha, len }
    }

    /// Bytes on the GPU (both planes).
    #[must_use]
    pub fn bytes(&self) -> u64 {
        u64::from(self.len.max(1)) * FRAME_BYTES_PER_PIXEL
    }

    /// Upload a CPU frame (tests, CPU-node outputs via `PlanStep::Upload`). Writes
    /// `min(src.len(), self.len)` pixels directly into wgpu staging memory (no allocation in our
    /// code; RT-safe apart from the wgpu call, which runs in a driver scope).
    pub fn upload(&self, queue: &wgpu::Queue, src: &Frame) {
        self.upload_view(queue, src.view());
    }

    /// [`upload`](Self::upload) from a borrowed view.
    pub fn upload_view(&self, queue: &wgpu::Queue, src: FrameRef<'_>) {
        upload_planes(queue, &self.rgbw, &self.alpha, self.len, src);
    }

    /// Blocking download into a CPU frame (tests and parity suite only; never on Render).
    ///
    /// # Errors
    /// [`GpuValidationError::DeviceLost`] if mapping fails (device lost), or the error the
    /// copy raised.
    pub fn download_blocking(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dst: &mut Frame,
    ) -> Result<(), GpuValidationError> {
        let len = self.len as usize;
        let rgbw_bytes = u64::from(self.len) * RGBW_BYTES_PER_PIXEL;
        let total = u64::from(self.len.max(1)) * FRAME_BYTES_PER_PIXEL;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.frame.download"),
            size: total,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("lux.frame.download"),
        });
        if self.len > 0 {
            enc.copy_buffer_to_buffer(&self.rgbw, 0, &staging, 0, rgbw_bytes);
            enc.copy_buffer_to_buffer(
                &self.alpha,
                0,
                &staging,
                rgbw_bytes,
                u64::from(self.len) * ALPHA_BYTES_PER_PIXEL,
            );
        }
        queue.submit(Some(enc.finish()));
        let bytes = map_read_blocking(device, &staging)?;
        unpack_frame(&bytes, len, &mut dst.view_mut());
        Ok(())
    }
}

/// Uploads `min(src.len(), len)` pixels of `src` into the planes `rgbw` / `alpha` through wgpu
/// staging memory (no allocation in our code; the wgpu calls run in a driver scope).
pub fn upload_planes(
    queue: &wgpu::Queue,
    rgbw: &wgpu::Buffer,
    alpha: &wgpu::Buffer,
    len: u32,
    src: FrameRef<'_>,
) {
    let n = src.len().min(len as usize);
    let Some(rgbw_size) = wgpu::BufferSize::new(n as u64 * RGBW_BYTES_PER_PIXEL) else {
        return;
    };
    let Some(alpha_size) = wgpu::BufferSize::new(n as u64 * ALPHA_BYTES_PER_PIXEL) else {
        return;
    };
    driver(|| {
        if let Some(mut view) = queue.write_buffer_with(rgbw, 0, rgbw_size) {
            view.slice(..)
                .write_iter((0..n).flat_map(|i| rgbw_bytes(&src, i)));
        }
        if let Some(mut view) = queue.write_buffer_with(alpha, 0, alpha_size) {
            view.slice(..)
                .write_iter(src.a[..n].iter().flat_map(|a| a.to_le_bytes()));
        }
    });
}

/// Maps `buffer` for reading, waits, and copies its contents out (tests / diagnostics only).
///
/// # Errors
/// [`GpuValidationError::DeviceLost`] if the map fails.
pub fn map_read_blocking(
    device: &wgpu::Device,
    buffer: &wgpu::Buffer,
) -> Result<Vec<u8>, GpuValidationError> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|_| GpuValidationError::DeviceLost)?;
    match rx.recv() {
        Ok(Ok(())) => {}
        _ => return Err(GpuValidationError::DeviceLost),
    }
    let out = super::device::with_mapped_view(|| {
        buffer
            .get_mapped_range(..)
            .map(|v| v.to_vec())
            .map_err(|e| GpuValidationError::Internal(e.to_string()))
    })
    .ok_or(GpuValidationError::DeviceLost)??;
    buffer.unmap();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn f16_roundtrip_exhaustive() {
        for h in 0..=u16::MAX {
            let f = f16_bits_to_f32(h);
            let back = f32_to_f16_bits(f);
            if f.is_nan() {
                assert_eq!(back & 0x7c00, 0x7c00, "{h:#06x}");
                assert_ne!(back & 0x03ff, 0, "{h:#06x}");
            } else {
                assert_eq!(back, h, "{h:#06x} -> {f} -> {back:#06x}");
            }
        }
    }

    #[test]
    fn f16_known_values() {
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
        assert_eq!(f32_to_f16_bits(65520.0), 0x7c00); // rounds to ∞
        assert_eq!(f32_to_f16_bits(5.960_464_5e-8), 0x0001); // smallest subnormal
        assert_eq!(f32_to_f16_bits(2.0e-8), 0x0000); // below half the smallest subnormal
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16_bits(0.1), 0x2e66);
        assert_eq!(pack_f16x2(1.0, -2.0), 0xc000_3c00);
        // Beyond the f16 range: saturated, never ∞ (NaN and ∞ themselves are kept).
        assert_eq!(pack_f16x2(1.0e6, -1.0e6), 0xfbff_7bff);
        assert_eq!(pack_f16x2(f32::INFINITY, 0.0), 0x0000_7c00);
        assert_eq!(unpack2x16float(0xc000_3c00), (1.0, -2.0));
    }

    proptest! {
        #[test]
        fn f16_rounding_is_nearest(x in -70_000.0f32..70_000.0) {
            let h = f32_to_f16_bits(x);
            let y = f16_bits_to_f32(h);
            if y.is_finite() {
                // Neighbours of h must not be closer to x.
                for n in [h.wrapping_sub(1), h.wrapping_add(1)] {
                    let z = f16_bits_to_f32(n);
                    if z.is_finite() && (n & 0x7fff) != 0x7c00 && (n ^ h) & 0x8000 == 0 {
                        prop_assert!((x - y).abs() <= (x - z).abs(), "{} {} {}", x, y, z);
                    }
                }
            } else {
                prop_assert!(x.abs() >= 65_520.0);
            }
        }

        #[test]
        fn unpack_inverts_pack_within_f16(vals in proptest::collection::vec(0.0f32..64.0, 1..64)) {
            let n = vals.len();
            let mut src = Frame::new(n);
            {
                let mut m = src.view_mut();
                for (i, v) in vals.iter().enumerate() {
                    m.set(i, [*v, v * 0.5, v * 0.25, 1.0 - v / 64.0, (v / 64.0).min(1.0)]);
                }
            }
            let view = src.view();
            let mut bytes = Vec::new();
            for i in 0..n {
                bytes.extend_from_slice(&rgbw_bytes(&view, i));
            }
            for a in view.a {
                bytes.extend_from_slice(&a.to_le_bytes());
            }
            let mut dst = Frame::new(n);
            unpack_frame(&bytes, n, &mut dst.view_mut());
            let d = dst.view();
            for i in 0..n {
                for (x, y) in [(view.r[i], d.r[i]), (view.g[i], d.g[i]), (view.b[i], d.b[i]),
                               (view.w[i], d.w[i])] {
                    prop_assert!((x - y).abs() <= x.abs() * 1e-3 + 1e-6);
                }
                prop_assert_eq!(view.a[i], d.a[i]);
            }
        }
    }
}
