//! The swap-time gather of GPU per-pixel state through a `PixelRemap` on a real device
//! (03 §9.4, 02 §6.7 / §8.5, M1c-C1 §10.3):
//!
//! - the remap table reaches the device verbatim (`new_to_old`, [`NO_SOURCE`] included): the
//!   index buffer every gather of an epoch reads;
//! - a feedback frame's two gathers ([`frame_gathers`]) produce exactly the CPU's planar
//!   gather of its feedback buffer (`lux_stage::gather_rows` per plane), at the frame's f16
//!   precision: survivors at their new index, added pixels transparent black, rows whose
//!   source lies outside the old frame skipped;
//! - the gather moves words, not floats: payloads that are denormal or NaN as `f32` (a packed
//!   `pack2x16float` word with a zero green half is an `f32` denormal) survive bit for bit.
//!
//! Device tests start with `gpu_or_skip` (a loud skip, or a failure under `LUX_REQUIRE_GPU=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lux_render::blend::Frame;
use lux_render::gpu::FrameEncoder;
use lux_render::gpu::GpuFrame;
use lux_render::gpu::frame::{f16_bits_to_f32, f32_to_f16_bits, map_read_blocking};
use lux_render::gpu::remap::{StateGather, frame_gathers, upload_remap_table};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_stage::{NO_SOURCE, PixelRemap, gather_rows};

/// Old pixels `0..4` → new pixels: old 2, an added pixel, old 0, old 3, a stale index outside
/// the old frame (skipped, stays fresh), old 1.
fn remap() -> PixelRemap {
    PixelRemap {
        from: 1,
        to: 2,
        new_to_old: vec![2, NO_SOURCE, 0, 3, 9, 1].into_boxed_slice(),
        kept: 4,
    }
}

/// Reads a whole buffer back (it must allow `COPY_SRC`).
fn read_words(ctx: &lux_render::gpu::GpuContext, buf: &wgpu::Buffer) -> Vec<u32> {
    let staging = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.readback"),
        size: buf.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    enc.copy_buffer_to_buffer(buf, 0, &staging, 0, buf.size());
    ctx.queue.submit(Some(enc.finish()));
    let bytes = map_read_blocking(&ctx.device, &staging).unwrap();
    bytemuck::cast_slice(&bytes).to_vec()
}

#[test]
fn remap_table_reaches_the_device_verbatim() {
    let Some(ctx) = gpu_or_skip("remap_table_reaches_the_device_verbatim") else {
        return;
    };
    let r = remap();
    let table = upload_remap_table(&ctx, &r).unwrap();
    assert_eq!(read_words(&ctx, &table), r.new_to_old.to_vec());
    // An empty remap (every pixel removed) still yields a valid, bindable buffer.
    let empty = PixelRemap {
        from: 1,
        to: 2,
        new_to_old: Box::new([]),
        kept: 0,
    };
    assert_eq!(upload_remap_table(&ctx, &empty).unwrap().size(), 4);
}

#[test]
fn feedback_frame_gather_matches_the_cpu_planar_gather() {
    let Some(ctx) = gpu_or_skip("feedback_frame_gather_matches_the_cpu_planar_gather") else {
        return;
    };
    let system = ctx.system_kernels().unwrap();
    let r = remap();
    let old_len = 4usize;
    let new_len = r.new_to_old.len();
    // Old history: distinct per pixel and plane; pixel 1 has a zero green (its packed RG word
    // is an `f32` denormal), pixel 3 is half transparent.
    let mut old = Frame::new(old_len);
    {
        let v = old.view_mut();
        for p in 0..old_len {
            let f = p as f32;
            v.r[p] = 0.125 + 0.25 * f;
            v.g[p] = if p == 1 { 0.0 } else { 0.0625 * (f + 1.0) };
            v.b[p] = 1.5 - 0.3 * f;
            v.w[p] = 0.01 * f;
            v.a[p] = if p == 3 { 0.5 } else { 1.0 };
        }
    }
    let src = GpuFrame::new(&ctx.device, old_len as u32);
    src.upload(&ctx.queue, &old);
    let dst = GpuFrame::new(&ctx.device, new_len as u32);
    let table = upload_remap_table(&ctx, &r).unwrap();
    let gathers = frame_gathers(&ctx, &system, &table, &src, &dst, new_len as u32).unwrap();
    let mut enc = FrameEncoder::new(&ctx.device);
    for g in &gathers {
        g.record(&mut enc);
    }
    enc.submit(&ctx.queue);
    let mut got = Frame::new(new_len);
    dst.download_blocking(&ctx.device, &ctx.queue, &mut got)
        .unwrap();

    // CPU reference: the planar feedback buffer (5 planes) gathered plane by plane, exactly as
    // `lux_engine::remap::run_jobs` does, at the GPU frame's f16 precision for RGBW.
    let f16 = |x: f32| f16_bits_to_f32(f32_to_f16_bits(x));
    let ov = old.view();
    let planes: [Vec<f32>; 5] = [
        ov.r.iter().map(|&x| f16(x)).collect(),
        ov.g.iter().map(|&x| f16(x)).collect(),
        ov.b.iter().map(|&x| f16(x)).collect(),
        ov.w.iter().map(|&x| f16(x)).collect(),
        ov.a.to_vec(),
    ];
    let gv = got.view();
    let got_planes = [gv.r, gv.g, gv.b, gv.w, gv.a];
    for (k, plane) in planes.iter().enumerate() {
        let mut want = vec![0.0f32; new_len];
        gather_rows(&r, plane, &mut want, 1);
        assert_eq!(got_planes[k], want.as_slice(), "plane {k}");
    }
    // Survivors carry their history; the added pixel and the stale row stay transparent black.
    assert_eq!(gv.r[0], f16(ov.r[2]));
    assert_eq!(gv.g[5], 0.0);
    assert_eq!(gv.a[3], 0.5);
    for p in [1, 4] {
        assert_eq!([gv.r[p], gv.g[p], gv.b[p], gv.w[p], gv.a[p]], [0.0; 5]);
    }
}

#[test]
fn state_gather_is_bit_exact() {
    let Some(ctx) = gpu_or_skip("state_gather_is_bit_exact") else {
        return;
    };
    let system = ctx.system_kernels().unwrap();
    let r = remap();
    // Two words per row; rows 0 and 1 hold an f32 denormal and a NaN with a payload.
    let old: [u32; 8] = [
        0x0000_3c00,
        0x7fc0_1234,
        0x8000_0001,
        0xffff_ffff,
        0x3f80_0000,
        0x0000_0001,
        0x7f80_0001,
        0x1234_5678,
    ];
    let usage =
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
    let src = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.src"),
        size: 32,
        usage,
        mapped_at_creation: false,
    });
    ctx.queue.write_buffer(&src, 0, bytemuck::cast_slice(&old));
    let rows = r.new_to_old.len() as u32;
    let dst = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.dst"),
        size: u64::from(rows) * 8,
        usage,
        mapped_at_creation: false,
    });
    let table = upload_remap_table(&ctx, &r).unwrap();
    let g = StateGather::new(&ctx, &system, &table, &src, &dst, rows, 2, 8).unwrap();
    let mut enc = FrameEncoder::new(&ctx.device);
    g.record(&mut enc);
    enc.submit(&ctx.queue);
    let mut want = vec![0u32; rows as usize * 2];
    gather_rows(&r, &old, &mut want, 2);
    assert_eq!(read_words(&ctx, &dst), want);
}
