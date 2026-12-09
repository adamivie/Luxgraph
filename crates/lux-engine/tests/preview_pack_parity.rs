//! The GPU-packed master preview is bit-exact against the CPU encoder (`lux_api::stream::
//! pixels::convert` of the unpacked master), for `rgb8` and `rgb565`, windows and decimation:
//! every binary16 value (negatives, subnormals, Inf, NaN) as a colour channel and as white,
//! and colour + white sums placed on and next to every sRGB code boundary.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lux_api::stream::pixels::{
    PixelFormat, PixelTap, convert, convert_layout, f32_to_f16_bits, srgb8_thresholds,
};
use lux_core::{FrameIndex, MonoNs};
use lux_engine::preview_pack::{PackLayout, PreviewPack};
use lux_render::blend::Frame;
use lux_render::gpu::frame::{RGBW_BYTES_PER_PIXEL, unpack_frame};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{FrameEncoder, GpuFrame};

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn half(&mut self) -> u16 {
        (self.next() >> 48) as u16
    }
}

/// `[r, g, b, w]` binary16 bits per pixel.
fn pixels(rng: &mut Rng) -> Vec<[u16; 4]> {
    let mut px = Vec::new();
    // Every half as a colour channel (white 0, then random white) and as white.
    for h in 0..=u16::MAX {
        px.push([h, h.rotate_left(5), !h, 0]);
        px.push([rng.half(), rng.half(), rng.half(), h]);
    }
    // Colour + white on and around every code boundary: w random in [0, 1), c the half
    // nearest to t[k] − w and its neighbours.
    for &t in srgb8_thresholds().iter().skip(1) {
        for _ in 0..24 {
            let w = f32_to_f16_bits((rng.next() >> 40) as f32 / (1u64 << 24) as f32 * t);
            let wf = lux_api::stream::pixels::f16_bits_to_f32(w);
            let c = f32_to_f16_bits(t - wf);
            for d in [-2i32, -1, 0, 1, 2] {
                let h = (i32::from(c) + d).clamp(0, 0xffff) as u16;
                px.push([h, c, h, w]);
            }
        }
    }
    px
}

#[test]
fn gpu_packed_preview_matches_the_cpu_encoder_bit_for_bit() {
    let Some(ctx) = gpu_or_skip("gpu_packed_preview_matches_the_cpu_encoder_bit_for_bit") else {
        return;
    };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let px = pixels(&mut rng);
    let n = u32::try_from(px.len()).unwrap();
    let master = GpuFrame::new(&ctx.device, n);
    let mut bytes = Vec::with_capacity(px.len() * RGBW_BYTES_PER_PIXEL as usize + px.len() * 4);
    for p in &px {
        for h in p {
            bytes.extend_from_slice(&h.to_le_bytes());
        }
    }
    ctx.queue.write_buffer(&master.rgbw, 0, &bytes);
    // The CPU reference reads the master the way Render does: unpacked from the download.
    bytes.resize(bytes.len() + px.len() * 4, 0);
    let mut cpu = Frame::new(px.len());
    unpack_frame(&bytes, px.len(), &mut cpu.view_mut());
    let view = cpu.view();
    let rgbw: Vec<[f32; 4]> = (0..px.len())
        .map(|i| [view.r[i], view.g[i], view.b[i], view.w[i]])
        .collect();

    let mut pack = PreviewPack::new(&ctx, &master, n).unwrap();
    let mut expected = Vec::new();
    let windows = [
        (0, n, 1u16),
        (0, n, 3),
        (17, n - 5, 1),
        (1, n, 2),
        (n / 3, n / 2, 7),
        (5, 6, 1),
        (n - 1, n, 1),
        (0, u32::MAX, 64),
    ];
    let mut frame = 0u64;
    for format in [PixelFormat::Rgb8, PixelFormat::Rgb565] {
        for &(a, b, d) in &windows {
            let sub = convert_layout(n, a, b, d, format, PixelTap::Master);
            let layout = PackLayout::of(&sub).unwrap();
            let want = convert(&rgbw, a, b, d, format, PixelTap::Master, &mut expected);
            assert_eq!(want, sub);
            frame += 1;
            let mut enc = FrameEncoder::new(&ctx.device);
            assert!(pack.record(
                &mut enc,
                &ctx.queue,
                layout,
                FrameIndex(frame),
                MonoNs(frame * 1000)
            ));
            enc.submit(&ctx.queue);
            let mut got = None;
            for _ in 0..1000 {
                let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
                let _ = pack.poll();
                if let Some(p) = pack.take() {
                    got = Some((p.layout, p.frame, p.frame_time, p.bytes.to_vec()));
                    break;
                }
            }
            let (l, f, t, data) = got.expect("pack delivered");
            assert_eq!((l, f, t), (layout, FrameIndex(frame), MonoNs(frame * 1000)));
            assert_eq!(data.len(), expected.len());
            if let Some(i) = data.iter().zip(&expected).position(|(a, b)| a != b) {
                let bpp = format.bytes_per_pixel();
                let p = i / bpp;
                let src = sub.first_pixel as usize + p * usize::from(sub.decimate);
                panic!(
                    "{format:?} window {a}..{b}/{d}: byte {i} (packed pixel {p}, master pixel \
                     {src}, halves {:04x?}, f32 {:?}): GPU {:?}, CPU {:?}",
                    px[src],
                    rgbw[src],
                    &data[p * bpp..(p + 1) * bpp],
                    &expected[p * bpp..(p + 1) * bpp],
                );
            }
        }
    }
}
