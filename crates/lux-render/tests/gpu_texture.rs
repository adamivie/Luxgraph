//! GPU texture path vs the CPU texture path (M1c-B1 §4, §10.2) under the **Precision contract**
//! (`tex_tol`, shared with the engine parity suite):
//!
//! * mip chains (`MipChain`, the `GenerateMips` step) vs `CpuImage::build_mips` per level, odd
//!   and degenerate sizes included (`tol_k`);
//! * the WGSL sampling helpers (`lx_tex_sample`, `lx_tex_sample_level`) vs `CpuImage::sample` /
//!   `sample_level`, inside and outside `[0, 1]²`, non-finite coordinates and LODs included
//!   (`tol_s`, trilinear);
//! * `BlendPass` (`comp.blend` on the GPU) vs `blend::blend` for every mode, with opacity edge
//!   values (NaN, negative, > 1) and mode edge values (negative, fractional, out of range).
//!
//! Device tests start with `gpu_or_skip` (a loud skip, or a failure under `LUX_REQUIRE_GPU=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod gpu_support;

use std::sync::Arc;

use gpu_support::tex_tol::{TexStage, tex_tol, ulp16};
use lux_core::Epoch;
use lux_graph::plan::{Lifetime, PlanStep, PlannedResource, RenderPlan, ResourceDesc};
use lux_render::Frame;
use lux_render::blend::{self, BlendMode};
use lux_render::gpu::blend_pass::{BlendPass, BlendPassDesc};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::texture::MipChain;
use lux_render::gpu::{
    FrameEncoder, GpuContext, GpuFrame, GpuGraphDesc, GpuGraphRuntime, GpuRecorder, TransientArena,
};
use lux_render::texture::CpuImage;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// f16 bits of `v`, which must be exactly representable as a normal f16 or zero.
fn f16_bits_exact(v: f32) -> u16 {
    if v == 0.0 {
        return 0;
    }
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xff) as i32 - 127 + 15;
    assert!((1..31).contains(&e), "{v} is outside the f16 normal range");
    assert_eq!(b & 0x1fff, 0, "{v} is not f16-exact");
    sign | ((e as u16) << 10) | ((b >> 13) & 0x3ff) as u16
}

/// f32 value of f16 bits.
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = i32::from((h >> 10) & 0x1f);
    let m = f32::from(h & 0x3ff);
    match e {
        0 => sign * m * 2f32.powi(-24),
        31 => {
            if m == 0.0 {
                sign * f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => sign * (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

/// Deterministic f16-exact texel values in `[0, 2)` with a few large neighbour steps.
fn texel(x: u32, y: u32, c: u32, salt: u32) -> f32 {
    let mut h = x
        .wrapping_mul(73_856_093)
        ^ y.wrapping_mul(19_349_663)
        ^ c.wrapping_mul(83_492_791)
        ^ salt.wrapping_mul(2_654_435_761);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h % 2048) as f32 / 1024.0
}

fn levels_of(w: u32, h: u32) -> u32 {
    32 - w.max(h).leading_zeros()
}

/// A mipped `rgba16float` texture whose level 0 is `img` (f16-exact values), plus the CPU image
/// with its CPU mip chain.
fn upload(ctx: &GpuContext, w: u32, h: u32, salt: u32) -> (wgpu::Texture, CpuImage) {
    let mut img = CpuImage::new(w, h);
    let mut bytes = Vec::with_capacity((w * h * 8) as usize);
    for y in 0..h {
        for x in 0..w {
            for c in 0..4 {
                let v = texel(x, y, c, salt);
                img.planes[c as usize][(y * w + x) as usize] = v;
                bytes.extend_from_slice(&f16_bits_exact(v).to_le_bytes());
            }
        }
    }
    img.build_mips();
    let tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test.tex"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels_of(w, h),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    ctx.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 8),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    (tex, img)
}

/// Runs the GPU mip chain of `tex` (the `GenerateMips` pass).
fn generate_mips(ctx: &GpuContext, tex: &wgpu::Texture) {
    let system = ctx.system_kernels().unwrap();
    let chain = MipChain::new(&ctx.device, &system.mip, tex).unwrap();
    let mut enc = FrameEncoder::new(&ctx.device);
    chain.record(&mut enc);
    enc.submit(&ctx.queue);
}

/// Blocking download of level `k` of `tex`: `[r, g, b, a]` planes.
fn download_level(ctx: &GpuContext, tex: &wgpu::Texture, k: u32) -> (u32, u32, [Vec<f32>; 4]) {
    let w = (tex.width() >> k).max(1);
    let h = (tex.height() >> k).max(1);
    let row = (w * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.download"),
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = ctx.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: k,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    ctx.queue.submit([enc.finish()]);
    let bytes = map_blocking(ctx, &buf);
    let mut planes: [Vec<f32>; 4] = Default::default();
    for y in 0..h {
        for x in 0..w {
            for (c, p) in planes.iter_mut().enumerate() {
                let o = (y * row + x * 8) as usize + c * 2;
                p.push(f16_to_f32(u16::from_le_bytes([bytes[o], bytes[o + 1]])));
            }
        }
    }
    (w, h, planes)
}

fn map_blocking(ctx: &GpuContext, buf: &wgpu::Buffer) -> Vec<u8> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    ctx.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    rx.recv().unwrap().unwrap();
    let out = slice.get_mapped_range().unwrap().to_vec();
    buf.unmap();
    out
}

/// Per-element `tol_k` of every level of `img`'s chain (level 0 exact).
fn mip_tols(img: &CpuImage) -> Vec<[Vec<f32>; 4]> {
    let (w0, h0, _) = img.level(0).unwrap();
    let n0 = (w0 * h0) as usize;
    let mut out: Vec<[Vec<f32>; 4]> = vec![std::array::from_fn(|_| vec![0.0; n0])];
    for k in 1..img.levels() {
        let (sw, sh, src) = img.level(k - 1).unwrap();
        let (dw, dh, _) = img.level(k).unwrap();
        let prev = &out[k - 1];
        let mut cur: [Vec<f32>; 4] = std::array::from_fn(|_| vec![0.0; (dw * dh) as usize]);
        for c in 0..4 {
            for y in 0..dh {
                for x in 0..dw {
                    let xs = [(2 * x).min(sw - 1), (2 * x + 1).min(sw - 1)];
                    let ys = [(2 * y).min(sh - 1), (2 * y + 1).min(sh - 1)];
                    let at = |xx: u32, yy: u32| (yy * sw + xx) as usize;
                    let idx = [
                        at(xs[0], ys[0]),
                        at(xs[1], ys[0]),
                        at(xs[0], ys[1]),
                        at(xs[1], ys[1]),
                    ];
                    cur[c][(y * dw + x) as usize] = tex_tol(TexStage::Mip {
                        taps: idx.map(|i| src[c][i]),
                        tols: idx.map(|i| prev[c][i]),
                    });
                }
            }
        }
        out.push(cur);
    }
    out
}

/// M1c-B1 §4.2: every level of the GPU mip chain matches `CpuImage::build_mips` within
/// `tol_k`, for power-of-two, odd, single-row and single-column sizes.
#[test]
fn mip_chain_matches_cpu_downsample_per_level() {
    let Some(ctx) = gpu_or_skip("mip_chain_matches_cpu_downsample_per_level") else {
        return;
    };
    for (i, &(w, h)) in [(8, 8), (7, 5), (13, 1), (1, 9), (64, 33), (3, 3), (1, 1)]
        .iter()
        .enumerate()
    {
        let (tex, img) = upload(&ctx, w, h, i as u32);
        generate_mips(&ctx, &tex);
        assert_eq!(tex.mip_level_count() as usize, img.levels(), "{w}×{h} levels");
        let tols = mip_tols(&img);
        let mut worst = 0.0f32;
        for k in 0..img.levels() {
            let (cw, ch, cpu) = img.level(k).unwrap();
            let (gw, gh, gpu) = download_level(&ctx, &tex, k as u32);
            assert_eq!((cw, ch), (gw, gh), "{w}×{h} level {k} size");
            for c in 0..4 {
                for (j, (a, b)) in cpu[c].iter().zip(&gpu[c]).enumerate() {
                    let tol = tols[k][c][j];
                    let d = (a - b).abs();
                    worst = worst.max(d / tol.max(f32::MIN_POSITIVE));
                    assert!(
                        d <= tol,
                        "{w}×{h} level {k} texel {j} plane {c}: cpu {a} gpu {b} |Δ| {d} > {tol}"
                    );
                }
            }
        }
        eprintln!("{w}×{h}: worst |Δ|/tol = {worst}");
    }
}

/// Sampling probe: the prelude plus one entry point that samples `tex` at every `(u, v, lod,
/// mode)` row (`mode` 0: `lx_tex_sample`, 1: `lx_tex_sample_level`).
fn probe_source() -> String {
    let mut s = String::new();
    lux_graph::wgsl::prelude::write_source(&mut s);
    s.push_str(
        r"
@group(0) @binding(0) var probe_tex: texture_2d<f32>;
@group(0) @binding(1) var<storage, read> probe_in: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> probe_out: array<vec4<f32>>;

@compute @workgroup_size(64)
fn probe_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&probe_in)) {
        return;
    }
    let q = probe_in[i];
    if (q.w > 0.5) {
        probe_out[i] = lx_tex_sample_level(probe_tex, q.xy, q.z);
    } else {
        probe_out[i] = lx_tex_sample(probe_tex, q.xy);
    }
}
",
    );
    s
}

fn run_probe(ctx: &GpuContext, tex: &wgpu::Texture, rows: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let module = ctx
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("test.probe"),
            source: wgpu::ShaderSource::Wgsl(probe_source().into()),
        });
    let pipeline = ctx
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("test.probe"),
            layout: None,
            module: &module,
            entry_point: Some("probe_main"),
            compilation_options: Default::default(),
            cache: None,
        });
    let input: Vec<f32> = rows.iter().flatten().copied().collect();
    let in_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.probe.in"),
        size: (input.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    ctx.queue
        .write_buffer(&in_buf, 0, bytemuck::cast_slice(&input));
    let size = (rows.len() * 16) as u64;
    let out_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.probe.out"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.probe.read"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: in_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: out_buf.as_entire_binding(),
            },
        ],
    });
    let mut enc = ctx.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups((rows.len() as u32).div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&out_buf, 0, &read, 0, size);
    ctx.queue.submit([enc.finish()]);
    let bytes = map_blocking(ctx, &read);
    let f: &[f32] = bytemuck::cast_slice(&bytes);
    f.chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect()
}

/// Bilinear bound of one sample of level `k` at `(u, v)` (taps and their `tol_k`).
fn sample_tol(img: &CpuImage, tols: &[[Vec<f32>; 4]], k: usize, u: f32, v: f32) -> [f32; 4] {
    let (w, h, planes) = img.level(k).unwrap();
    let u = if u.is_finite() { u } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let x = u * w as f32 - 0.5;
    let y = v * h as f32 - 0.5;
    let cx = |x: f32| (x.max(0.0) as u32).min(w - 1);
    let cy = |y: f32| (y.max(0.0) as u32).min(h - 1);
    let (xa, xb) = (cx(x.floor()), cx(x.floor() + 1.0));
    let (ya, yb) = (cy(y.floor()), cy(y.floor() + 1.0));
    let idx = [ya * w + xa, ya * w + xb, yb * w + xa, yb * w + xb].map(|i| i as usize);
    std::array::from_fn(|c| {
        tex_tol(TexStage::Sample {
            taps: idx.map(|i| planes[c][i]),
            tols: idx.map(|i| tols[k][c][i]),
            x,
            y,
        })
    })
}

/// M1c-B1 §4.3/§4.4: the WGSL sampling helpers match `CpuImage::sample` / `sample_level`
/// within `tol_s` (and the trilinear term) over the GPU-generated mip chain: in and out of
/// `[0, 1]²` (clamp-to-edge), at texel centres and edges, with non-finite UVs (read as 0) and
/// LODs below 0, between levels, past the last level and non-finite (read as level 0).
#[test]
fn sampling_helpers_match_cpu_bilinear_and_trilinear() {
    let Some(ctx) = gpu_or_skip("sampling_helpers_match_cpu_bilinear_and_trilinear") else {
        return;
    };
    for (salt, &(w, h)) in [(37u32, 21u32), (16, 16), (5, 1)].iter().enumerate() {
        let (tex, img) = upload(&ctx, w, h, 100 + salt as u32);
        generate_mips(&ctx, &tex);
        let tols = mip_tols(&img);
        let max_l = (img.levels() - 1) as f32;
        let mut rows: Vec<[f32; 4]> = Vec::new();
        let mut s = 0x1234_5678u32 ^ salt as u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s >> 8) as f32 / 16_777_216.0
        };
        let lods = [
            -1.0,
            0.0,
            0.25,
            0.5,
            1.0,
            1.75,
            max_l - 0.5,
            max_l,
            max_l + 3.0,
            f32::NAN,
            f32::INFINITY,
        ];
        for _ in 0..400 {
            let u = rnd() * 1.5 - 0.25;
            let v = rnd() * 1.5 - 0.25;
            rows.push([u, v, 0.0, 0.0]);
            for &l in &lods {
                rows.push([u, v, l, 1.0]);
            }
        }
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            rows.push([u, 0.5, 0.0, 0.0]);
            rows.push([x as f32 / w as f32, 1.0, 0.0, 0.0]);
        }
        for &bad in &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            rows.push([bad, 0.3, 0.0, 0.0]);
            rows.push([0.7, bad, 1.0, 1.0]);
        }
        let gpu = run_probe(&ctx, &tex, &rows);
        if std::env::var_os("DBG_PROBE").is_some() {
            for (q, g) in rows.iter().zip(&gpu).take(24) {
                eprintln!("{q:?} -> {g:?} cpu {:?}", if q[3] > 0.5 { img.sample_level(q[0], q[1], q[2]) } else { img.sample(q[0], q[1]) });
            }
        }
        let mut worst = 0.0f32;
        for (i, (q, g)) in rows.iter().zip(&gpu).enumerate() {
            let [u, v, lod, mode] = *q;
            let (cpu, tol) = if mode > 0.5 {
                let l = if lod.is_finite() {
                    lod.clamp(0.0, max_l)
                } else {
                    0.0
                };
                let k0 = l.floor();
                let t = l - k0;
                let k0 = k0 as usize;
                let ta = sample_tol(&img, &tols, k0, u, v);
                let a = img.sample_level(u, v, k0 as f32);
                if t <= 0.0 {
                    (a, ta)
                } else {
                    let tb = sample_tol(&img, &tols, k0 + 1, u, v);
                    let b = img.sample_level(u, v, (k0 + 1) as f32);
                    let tol = std::array::from_fn(|c| {
                        tex_tol(TexStage::Trilinear {
                            a: a[c],
                            ta: ta[c],
                            b: b[c],
                            tb: tb[c],
                        })
                    });
                    (img.sample_level(u, v, lod), tol)
                }
            } else {
                (img.sample(u, v), sample_tol(&img, &tols, 0, u, v))
            };
            for c in 0..4 {
                let d = (cpu[c] - g[c]).abs();
                worst = worst.max(d / tol[c].max(f32::MIN_POSITIVE));
                assert!(
                    d <= tol[c],
                    "{w}×{h} row {i} {q:?} plane {c}: cpu {} gpu {} |Δ| {d} > {}",
                    cpu[c],
                    g[c],
                    tol[c]
                );
            }
        }
        eprintln!("{w}×{h}: {} samples, worst |Δ|/tol = {worst}", rows.len());
    }
}

/// A frame of `n` pixels with deterministic premultiplied values (α ∈ [0, 1], RGB ≤ α·2 so
/// HDR values appear, W in [0, 1]).
fn blend_frame(n: usize, salt: u32) -> Frame {
    let mut f = Frame::new(n);
    let mut v = f.view_mut();
    for i in 0..n {
        let t = |c: u32| texel(i as u32, salt, c, salt) / 2.0;
        let a = t(3);
        v.set(i, [t(0) * a * 2.0, t(1) * a, t(2) * a * 1.5, t(4), a]);
    }
    f
}

/// M1c-B1 §4.6: `comp.blend` as a GPU `BlendPass` matches `blend::blend` (copy `a`, composite
/// `b` with the node's mode and opacity read from the param block every frame) for all 17
/// modes and edge params, with the CPU result stored through f16 (`+ ulp16` per element on
/// top of the inputs' f16 rounding and the blend arithmetic).
#[test]
fn blend_pass_matches_cpu_blend_for_every_mode() {
    let Some(ctx) = gpu_or_skip("blend_pass_matches_cpu_blend_for_every_mode") else {
        return;
    };
    let n = 509usize;
    let a = blend_frame(n, 1);
    let b = blend_frame(n, 2);
    // The GPU reads the inputs through f16: compare against the CPU blend of the f16 inputs.
    let ga = GpuFrame::new(&ctx.device, n as u32);
    let gb = GpuFrame::new(&ctx.device, n as u32);
    ga.upload(&ctx.queue, &a);
    gb.upload(&ctx.queue, &b);
    let a16 = gpu_support::download(&ctx, &ga);
    let b16 = gpu_support::download(&ctx, &gb);
    let plan = Arc::new({
        let mut resources = vec![
            PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha: true },
                lifetime: Lifetime::Pinned,
                slot: 0,
            },
            PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha: true },
                lifetime: Lifetime::Pinned,
                slot: 0,
            },
            PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha: true },
                lifetime: Lifetime::Exported,
                slot: 0,
            },
        ];
        let transient = lux_graph::plan::allocate(&mut resources);
        RenderPlan {
            steps: vec![
                PlanStep::InputFrame { index: 0, dst: 0 },
                PlanStep::InputFrame { index: 1, dst: 1 },
                PlanStep::GpuPass { node: 0 },
            ]
            .into(),
            resources: resources.into(),
            transient,
            output: Some(2),
            ..RenderPlan::default()
        }
    });
    let arena = TransientArena::build(&ctx.device, &plan.transient, 1, n as u32);
    let columns = gpu_support::columns(&ctx, n as u32);
    let system = ctx.system_kernels().unwrap();
    let inputs = [&ga, &gb];
    let mut rt = GpuGraphRuntime::build(
        &ctx,
        GpuGraphDesc {
            program: None,
            plan: Arc::clone(&plan),
            kernels: Vec::new(),
            exported: 0,
            pixels: n as u32,
            domain: None,
            columns: &columns,
            arena: &arena,
            swap_pairs: &[],
            inputs: &inputs,
            buffers: Vec::new(),
            passes: Vec::new(),
            pass_builders: vec![(
                0,
                BlendPass::new(BlendPassDesc {
                    a: Some(0),
                    b: Some(1),
                    out: 2,
                    mode_offset: 4,
                    opacity_offset: 9,
                }),
            )],
            carried: Vec::new(),
            uniform_floats: 16,
            control_regs: 1,
            system: &system,
            epoch: Epoch(1),
        },
    )
    .unwrap();
    let modes: Vec<f32> = (0..17)
        .map(|m| m as f32)
        .chain([-1.0, 2.6, 16.9, 17.0, 99.0, f32::NAN])
        .collect();
    let opacities = [1.0, 0.37, 0.0, -0.5, 1.7, f32::NAN];
    let mut cases = 0;
    for &m in &modes {
        for &o in &opacities {
            rt.uniforms_mut()[4] = m;
            rt.uniforms_mut()[9] = o;
            let mut enc = FrameEncoder::new(&ctx.device);
            rt.record(&mut enc);
            enc.submit(&ctx.queue);
            let got = gpu_support::download(&ctx, &arena.exported[0]);
            // CPU arm (`runtime.rs`, `BuiltinOp::Blend`).
            let mode = BlendMode::from_index(m as u16).unwrap_or_default();
            let mut want = Frame::new(n);
            blend::copy(&mut want.view_mut(), a16.view());
            blend::blend(mode, &mut want.view_mut(), b16.view(), o, 1.0);
            let (w, g) = (want.view(), got.view());
            for (k, (x, y)) in [
                (w.r, g.r),
                (w.g, g.g),
                (w.b, g.b),
                (w.w, g.w),
                (w.a, g.a),
            ]
            .into_iter()
            .enumerate()
            {
                for (i, (p, q)) in x.iter().zip(y).enumerate() {
                    // f32 blend arithmetic (a few correctly rounded ops on values ≤ 4, FMA
                    // contraction allowed) + the f16 store of the output. Alpha is stored
                    // as f32.
                    let arith = 16.0 * f32::EPSILON * p.abs().max(1.0);
                    let tol = if k == 4 {
                        arith
                    } else {
                        arith + ulp16(p.abs() + arith)
                    };
                    assert!(
                        (p - q).abs() <= tol,
                        "mode {m} opacity {o} plane {k} pixel {i}: cpu {p} gpu {q} > {tol}"
                    );
                }
            }
            cases += 1;
        }
    }
    assert_eq!(cases, modes.len() * opacities.len());
}

/// The per-element bound helper itself: the store / output stages add exactly one f16 ULP of
/// the magnitude, and a convex sample of exact taps at exact weights adds only rounding.
#[test]
fn tex_tol_stages_follow_the_contract() {
    assert_eq!(tex_tol(TexStage::Store { e_field: 0.0, v: 0.75 }), ulp16(0.75));
    assert_eq!(ulp16(0.75), 1.0 / 2048.0);
    let t = tex_tol(TexStage::Output { v: 3.0, tol: 0.0 });
    assert_eq!(t, 1.0 / 512.0);
    let s = tex_tol(TexStage::Sample {
        taps: [1.0; 4],
        tols: [0.0; 4],
        x: 3.0,
        y: 2.0,
    });
    assert!(s > 0.0 && s < 1.0e-6, "{s}");
    let m = tex_tol(TexStage::Mip {
        taps: [0.5, 0.5, 0.5, 0.5],
        tols: [1.0e-3, 0.0, 0.0, 0.0],
    });
    assert!(m > 1.0e-3 + ulp16(0.5) && m < 1.0e-3 + 2.0 * ulp16(0.5), "{m}");
}
