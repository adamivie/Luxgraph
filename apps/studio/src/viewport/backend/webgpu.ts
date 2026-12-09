/**
 * WebGPU renderer backend (preferred when `navigator.gpu` yields an adapter in
 * the worker; docs/dev/M1c-frontend.md §3.2). Same passes and the same scene
 * contract as the WebGL2 backend; WGSL shaders live next to this file. Pixel
 * parity with WebGL2 is asserted where both are available (§6.4).
 *
 * Storage buffers replace the WebGL2 table textures: positions (`f32×3`),
 * emitter index, per-emitter transforms and the raw decoded colour bytes
 * (read as `u32` words, so `writeBuffer` uploads the decoder output as is).
 *
 * Owner: stage agent.
 */

import { type PixelGeometry } from '../lxpg';
import { type OverlayLayer, type ViewportQuality, type ViewportTheme } from '../protocol';
import {
  type BackendFactory,
  type ColourFrame,
  type FrameParams,
  type PickResult,
  type RendererBackend,
} from './types';
import { estimateBulbM, rangesTotal } from './webgl2';
import { WGSL_BLOOM, WGSL_BULB, WGSL_COMPOSITE, WGSL_GRID, WGSL_RING } from './wgsl';

/** WebGPU usage flags (spec values; the DOM lib declares the types but not these globals). */
const BufferUsage = {
  MAP_READ: 1,
  COPY_SRC: 4,
  COPY_DST: 8,
  VERTEX: 32,
  UNIFORM: 64,
  STORAGE: 128,
  QUERY_RESOLVE: 512,
} as const;
const TextureUsage = { COPY_SRC: 1, TEXTURE_BINDING: 4, RENDER_ATTACHMENT: 16 } as const;
const MapMode = { READ: 1 } as const;

const FORMAT_CODE = { rgb8: 0, rgb565: 1, rgbw8: 2, rgb16f: 3 } as const;
const HDR_FORMAT: GPUTextureFormat = 'rgba16float';
/** Uniform block size (bytes) shared by the bulb/ring/grid pipelines. */
const UNIFORM_BYTES = 256;

interface Overlay {
  readonly ranges: Uint32Array;
  readonly color: readonly [number, number, number] | null;
}

function align4(n: number): number {
  return (n + 3) & ~3;
}

export const createWebgpuBackend: BackendFactory = async (canvas) => {
  const gpu = (globalThis.navigator as Navigator | undefined)?.gpu;
  if (gpu === undefined) throw new Error('WebGPU unavailable');
  const adapter = await gpu.requestAdapter({ powerPreference: 'high-performance' });
  if (adapter === null) throw new Error('no WebGPU adapter');
  const timestamps = adapter.features.has('timestamp-query');
  const device = await adapter.requestDevice({ requiredFeatures: timestamps ? ['timestamp-query'] : [] });
  const ctx = canvas.getContext('webgpu') as GPUCanvasContext | null;
  if (ctx === null) throw new Error('WebGPU canvas context unavailable');
  const presentFormat = gpu.getPreferredCanvasFormat();
  ctx.configure({ device, format: presentFormat, alphaMode: 'opaque' });
  return build(device, ctx, presentFormat, canvas, timestamps);
};

function build(
  device: GPUDevice,
  ctx: GPUCanvasContext,
  presentFormat: GPUTextureFormat,
  canvas: OffscreenCanvas | HTMLCanvasElement,
  timestamps: boolean,
): RendererBackend {
  const module = (code: string): GPUShaderModule => device.createShaderModule({ code });
  const bulbModule = module(WGSL_BULB);
  const ringModule = module(WGSL_RING);
  const gridModule = module(WGSL_GRID);
  const bloomModule = module(WGSL_BLOOM);
  const compModule = module(WGSL_COMPOSITE);

  const additive: GPUBlendState = {
    color: { srcFactor: 'one', dstFactor: 'one', operation: 'add' },
    alpha: { srcFactor: 'one', dstFactor: 'one', operation: 'add' },
  };
  const over: GPUBlendState = {
    color: { srcFactor: 'one', dstFactor: 'one-minus-src-alpha', operation: 'add' },
    alpha: { srcFactor: 'one', dstFactor: 'one-minus-src-alpha', operation: 'add' },
  };
  const screen: GPUBlendState = {
    color: { srcFactor: 'one-minus-dst', dstFactor: 'one', operation: 'add' },
    alpha: { srcFactor: 'zero', dstFactor: 'one', operation: 'add' },
  };

  const bulbPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: bulbModule, entryPoint: 'vs' },
    fragment: { module: bulbModule, entryPoint: 'fs', targets: [{ format: HDR_FORMAT, blend: additive }] },
    primitive: { topology: 'triangle-strip' },
  });
  const pickPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: bulbModule, entryPoint: 'vs' },
    fragment: { module: bulbModule, entryPoint: 'fs_pick', targets: [{ format: 'r32uint' }] },
    primitive: { topology: 'triangle-strip' },
  });
  const ringPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: ringModule, entryPoint: 'vs' },
    fragment: { module: ringModule, entryPoint: 'fs', targets: [{ format: presentFormat, blend: over }] },
    primitive: { topology: 'triangle-strip' },
  });
  const wirePipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: ringModule, entryPoint: 'vs_wire' },
    fragment: { module: ringModule, entryPoint: 'fs_wire', targets: [{ format: presentFormat, blend: over }] },
    primitive: { topology: 'line-strip' },
  });
  const gridPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: {
      module: gridModule,
      entryPoint: 'vs',
      buffers: [{ arrayStride: 12, attributes: [{ shaderLocation: 0, offset: 0, format: 'float32x3' }] }],
    },
    fragment: { module: gridModule, entryPoint: 'fs', targets: [{ format: presentFormat, blend: screen }] },
    primitive: { topology: 'line-list' },
  });
  const downPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: bloomModule, entryPoint: 'vs' },
    fragment: { module: bloomModule, entryPoint: 'fs_down', targets: [{ format: HDR_FORMAT }] },
  });
  const upPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: bloomModule, entryPoint: 'vs' },
    fragment: { module: bloomModule, entryPoint: 'fs_up', targets: [{ format: HDR_FORMAT, blend: additive }] },
  });
  const compPipe = device.createRenderPipeline({
    layout: 'auto',
    vertex: { module: compModule, entryPoint: 'vs' },
    fragment: { module: compModule, entryPoint: 'fs', targets: [{ format: presentFormat }] },
  });
  const sampler = device.createSampler({ magFilter: 'linear', minFilter: 'linear' });

  const gridData: number[] = [];
  for (let i = -40; i <= 40; i += 1) {
    const major = i % 5 === 0 ? 1 : 0;
    gridData.push(i, -40, major, i, 40, major, -40, i, major, 40, i, major);
  }
  const gridBuf = device.createBuffer({
    size: gridData.length * 4,
    usage: BufferUsage.VERTEX | BufferUsage.COPY_DST,
  });
  device.queue.writeBuffer(gridBuf, 0, new Float32Array(gridData));

  const storage = (size: number): GPUBuffer =>
    device.createBuffer({ size: Math.max(16, align4(size)), usage: BufferUsage.STORAGE | BufferUsage.COPY_DST });

  let theme: ViewportTheme | null = null;
  let quality: ViewportQuality = { bloom: true, bloomScale: 0.5, bloomLevels: 5, msaa: 0, maxPoints: 1_000_000 };
  let geometry: PixelGeometry | null = null;
  let bulbM = 0.035;
  let posBuf = storage(16);
  let emitBuf = storage(16);
  let xformBuf = storage(64);
  let xformCount = 0;
  const xformSet = new Set<number>();
  let colBuf = storage(16);
  let colFrame: { first: number; count: number; decimate: number; format: number } | null = null;
  const overlays = new Map<OverlayLayer, Overlay>();
  let width = 1;
  let height = 1;
  let dprCur = 1;
  let hdr: GPUTexture | null = null;
  let bloom: GPUTexture[] = [];
  let lastParams: FrameParams | null = null;
  let gpuMs: number | null = null;
  let gpuSamples: number[] = [];
  const querySet = timestamps ? device.createQuerySet({ type: 'timestamp', count: 2 }) : null;
  const queryBuf = timestamps
    ? device.createBuffer({ size: 16, usage: BufferUsage.QUERY_RESOLVE | BufferUsage.COPY_SRC })
    : null;
  const readBuf = timestamps
    ? device.createBuffer({ size: 16, usage: BufferUsage.MAP_READ | BufferUsage.COPY_DST })
    : null;
  let timerBusy = false;

  const uniformPool: GPUBuffer[] = [];
  let uniformNext = 0;
  const uniforms = (data: ArrayBuffer): GPUBuffer => {
    let b = uniformPool[uniformNext];
    if (b === undefined) {
      b = device.createBuffer({ size: UNIFORM_BYTES, usage: BufferUsage.UNIFORM | BufferUsage.COPY_DST });
      uniformPool.push(b);
    }
    uniformNext += 1;
    device.queue.writeBuffer(b, 0, data);
    return b;
  };

  /** Common uniform block: viewProj, viewport, proj11, ortho, len, hasXform, then pass-specific words. */
  const commonUniforms = (params: FrameParams, extra: (f: Float32Array, u: Uint32Array) => void): ArrayBuffer => {
    const buf = new ArrayBuffer(UNIFORM_BYTES);
    const f = new Float32Array(buf);
    const u = new Uint32Array(buf);
    f.set(params.camera.viewProj, 0);
    f[16] = width;
    f[17] = height;
    f[18] = params.camera.proj[5] ?? 1;
    u[19] = (params.camera.proj[15] ?? 0) === 1 ? 1 : 0;
    u[20] = geometry?.len ?? 0;
    u[21] = xformSet.size > 0 ? 1 : 0;
    extra(f, u);
    return buf;
  };

  const rebuildTargets = (): void => {
    hdr?.destroy();
    bloom.forEach((t) => {
      t.destroy();
    });
    hdr = device.createTexture({
      size: [width, height],
      format: HDR_FORMAT,
      usage: TextureUsage.RENDER_ATTACHMENT | TextureUsage.TEXTURE_BINDING,
    });
    bloom = [];
    if (!quality.bloom) return;
    let w = Math.max(1, Math.round(width * quality.bloomScale));
    let h = Math.max(1, Math.round(height * quality.bloomScale));
    for (let i = 0; i < quality.bloomLevels && w >= 2 && h >= 2; i += 1) {
      bloom.push(
        device.createTexture({
          size: [w, h],
          format: HDR_FORMAT,
          usage: TextureUsage.RENDER_ATTACHMENT | TextureUsage.TEXTURE_BINDING,
        }),
      );
      w = Math.max(1, w >> 1);
      h = Math.max(1, h >> 1);
    }
  };

  const tableBinds = (pipe: GPURenderPipeline, ub: GPUBuffer, withColours: boolean): GPUBindGroup =>
    device.createBindGroup({
      layout: pipe.getBindGroupLayout(0),
      entries: [
        { binding: 0, resource: { buffer: ub } },
        { binding: 1, resource: { buffer: posBuf } },
        { binding: 2, resource: { buffer: emitBuf } },
        { binding: 3, resource: { buffer: xformBuf } },
        ...(withColours ? [{ binding: 4, resource: { buffer: colBuf } }] : []),
      ],
    });

  const bulbCounts = (): { n: number; step: number; first: number; d: number; cols: number } => {
    const g = geometry;
    if (g === null) return { n: 0, step: 1, first: 0, d: 1, cols: 0 };
    const f = colFrame;
    const d = f?.decimate ?? Math.max(1, Math.ceil(g.len / quality.maxPoints));
    const total = f !== null ? f.count : Math.ceil(g.len / d);
    const step = Math.max(1, Math.ceil(total / Math.max(1, quality.maxPoints)));
    return { n: Math.ceil(total / step), step, first: f?.first ?? 0, d, cols: f?.count ?? 0 };
  };

  const bulbUniforms = (params: FrameParams, pick: boolean): GPUBuffer => {
    const { step, first, d, cols } = bulbCounts();
    const unlit = params.showUnlit && theme !== null ? theme.unlitBulb : ([0, 0, 0] as const);
    return uniforms(
      commonUniforms(params, (f, u) => {
        u[22] = first;
        u[23] = d;
        u[24] = step;
        u[25] = cols;
        u[26] = colFrame?.format ?? 0;
        u[27] = params.colour === 'wire' ? 2 : 0;
        f[28] = bulbM;
        f[29] = params.bulbScale;
        f[30] = params.exposure;
        u[31] = pick ? 1 : 0;
        f[32] = unlit[0] * 0.035;
        f[33] = unlit[1] * 0.035;
        f[34] = unlit[2] * 0.035;
      }),
    );
  };

  const render = (params: FrameParams): void => {
    lastParams = params;
    if (hdr === null) rebuildTargets();
    if (hdr === null) return;
    uniformNext = 0;
    const enc = device.createCommandEncoder();
    const { n } = bulbCounts();
    const tsWrites = querySet !== null ? { querySet, beginningOfPassWriteIndex: 0, endOfPassWriteIndex: 1 } : undefined;
    // 1. Bulbs → HDR.
    const bp = enc.beginRenderPass({
      colorAttachments: [{ view: hdr.createView(), loadOp: 'clear', storeOp: 'store', clearValue: [0, 0, 0, 1] }],
      ...(tsWrites !== undefined && !timerBusy ? { timestampWrites: tsWrites } : {}),
    });
    if (n > 0 && geometry !== null) {
      bp.setPipeline(bulbPipe);
      bp.setBindGroup(0, tableBinds(bulbPipe, bulbUniforms(params, false), true));
      bp.draw(4, n);
    }
    bp.end();
    // 2. Bloom.
    const bloomPass = (
      pipe: GPURenderPipeline,
      src: GPUTexture,
      dst: GPUTexture,
      weight: number,
      load: GPULoadOp,
    ): void => {
      const ub = new Float32Array(4);
      ub[0] = (pipe === downPipe ? 0.5 : 1) / src.width;
      ub[1] = (pipe === downPipe ? 0.5 : 1) / src.height;
      ub[2] = weight;
      const buf = uniforms(ub.buffer);
      const pass = enc.beginRenderPass({
        colorAttachments: [{ view: dst.createView(), loadOp: load, storeOp: 'store', clearValue: [0, 0, 0, 1] }],
      });
      pass.setPipeline(pipe);
      pass.setBindGroup(
        0,
        device.createBindGroup({
          layout: pipe.getBindGroupLayout(0),
          entries: [
            { binding: 0, resource: { buffer: buf } },
            { binding: 1, resource: sampler },
            { binding: 2, resource: src.createView() },
          ],
        }),
      );
      pass.draw(3);
      pass.end();
    };
    if (quality.bloom && bloom.length > 0) {
      let src = hdr;
      for (const t of bloom) {
        bloomPass(downPipe, src, t, 1, 'clear');
        src = t;
      }
      for (let i = bloom.length - 1; i > 0; i -= 1) {
        const s = bloom[i];
        const dst = bloom[i - 1];
        if (s !== undefined && dst !== undefined) bloomPass(upPipe, s, dst, 0.85, 'load');
      }
    }
    // 3. Composite → swap chain.
    const out = ctx.getCurrentTexture();
    const cu = new Float32Array(8);
    const bg = theme?.background ?? [0, 0, 0];
    cu.set([bg[0], bg[1], bg[2], 0.55, quality.bloom && bloom.length > 0 ? 1 : 0], 0);
    const b0 = bloom[0] ?? hdr;
    const cp = enc.beginRenderPass({
      colorAttachments: [{ view: out.createView(), loadOp: 'clear', storeOp: 'store', clearValue: [0, 0, 0, 1] }],
    });
    cp.setPipeline(compPipe);
    cp.setBindGroup(
      0,
      device.createBindGroup({
        layout: compPipe.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: { buffer: uniforms(cu.buffer) } },
          { binding: 1, resource: sampler },
          { binding: 2, resource: hdr.createView() },
          { binding: 3, resource: b0.createView() },
        ],
      }),
    );
    cp.draw(3);
    // 4. Grid + overlays.
    if (theme !== null) {
      const gu = commonUniforms(params, (f) => {
        f.set(theme?.gridMinor ?? [0, 0, 0, 0], 24);
        f.set(theme?.gridMajor ?? [0, 0, 0, 0], 28);
      });
      cp.setPipeline(gridPipe);
      cp.setBindGroup(
        0,
        device.createBindGroup({
          layout: gridPipe.getBindGroupLayout(0),
          entries: [{ binding: 0, resource: { buffer: uniforms(gu) } }],
        }),
      );
      cp.setVertexBuffer(0, gridBuf);
      cp.draw(gridData.length / 3);
    }
    if (geometry !== null) {
      for (const [layer, ov] of overlays) {
        if (layer === 'labels' || layer === 'gizmo' || layer === 'canvasBounds') continue;
        const t = theme;
        const color =
          ov.color ??
          (t === null
            ? ([1, 1, 1] as const)
            : layer === 'hover'
              ? t.hover
              : layer === 'health'
                ? t.degraded
                : layer === 'wiring'
                  ? t.wireIn
                  : t.selection);
        const total = rangesTotal(ov.ranges);
        if (total === 0) continue;
        const step = Math.max(1, Math.ceil(total / 200_000));
        for (let i = 0; i + 1 < ov.ranges.length; i += 2) {
          const a = ov.ranges[i] ?? 0;
          const b = ov.ranges[i + 1] ?? 0;
          if (b <= a) continue;
          const wireStep = Math.max(1, Math.ceil((b - a) / 20_000));
          const end = theme?.wireEnd ?? color;
          const ub = commonUniforms(params, (f, u) => {
            u[22] = a;
            u[23] = b;
            u[24] = layer === 'wiring' ? wireStep : step;
            u[25] = layer === 'health' ? 1 : 0;
            f[26] = bulbM;
            f[27] = params.bulbScale;
            f[28] = layer === 'walk' ? 7 : 2.5;
            f.set([color[0], color[1], color[2], layer === 'hover' ? 0.75 : 0.95], 32);
            f.set([end[0], end[1], end[2], 1], 36);
          });
          const pipe = layer === 'wiring' ? wirePipe : ringPipe;
          cp.setPipeline(pipe);
          cp.setBindGroup(0, tableBinds(pipe, uniforms(ub), false));
          if (layer === 'wiring') {
            if (b - a >= 2) cp.draw(Math.ceil((b - a) / wireStep) + 1);
          } else cp.draw(4, Math.ceil((b - a) / step));
        }
      }
    }
    cp.end();
    const timing = querySet !== null && queryBuf !== null && readBuf !== null && !timerBusy;
    if (timing) {
      enc.resolveQuerySet(querySet, 0, 2, queryBuf, 0);
      enc.copyBufferToBuffer(queryBuf, 0, readBuf, 0, 16);
    }
    device.queue.submit([enc.finish()]);
    if (timing) {
      timerBusy = true;
      readBuf.mapAsync(MapMode.READ).then(
        () => {
          const t = new BigUint64Array(readBuf.getMappedRange());
          const dt = Number((t[1] ?? 0n) - (t[0] ?? 0n));
          if (dt > 0) {
            gpuMs = dt / 1e6;
            if (gpuSamples.length < 1024) gpuSamples.push(gpuMs);
          }
          readBuf.unmap();
          timerBusy = false;
        },
        () => {
          timerBusy = false;
        },
      );
    }
  };

  const pick = async (x: number, y: number): Promise<PickResult> => {
    const params = lastParams;
    const g = geometry;
    if (params === null || g === null) return { pixel: null, emitter: null };
    const R = 3;
    const size = 2 * R + 1;
    const px = Math.min(width - 1, Math.max(0, Math.floor(x * dprCur)));
    const py = Math.min(height - 1, Math.max(0, Math.floor(y * dprCur)));
    const tex = device.createTexture({
      size: [width, height],
      format: 'r32uint',
      usage: TextureUsage.RENDER_ATTACHMENT | TextureUsage.COPY_SRC,
    });
    uniformNext = 0;
    const enc = device.createCommandEncoder();
    const pass = enc.beginRenderPass({
      colorAttachments: [{ view: tex.createView(), loadOp: 'clear', storeOp: 'store', clearValue: [0, 0, 0, 0] }],
    });
    const x0 = Math.max(0, px - R);
    const y0 = Math.max(0, py - R);
    const w = Math.min(size, width - x0);
    const h = Math.min(size, height - y0);
    pass.setScissorRect(x0, y0, w, h);
    pass.setPipeline(pickPipe);
    pass.setBindGroup(0, tableBinds(pickPipe, bulbUniforms(params, true), true));
    pass.draw(4, bulbCounts().n);
    pass.end();
    const bytesPerRow = 256;
    const out = device.createBuffer({
      size: bytesPerRow * h,
      usage: BufferUsage.COPY_DST | BufferUsage.MAP_READ,
    });
    enc.copyTextureToBuffer({ texture: tex, origin: [x0, y0] }, { buffer: out, bytesPerRow }, [w, h]);
    device.queue.submit([enc.finish()]);
    await out.mapAsync(MapMode.READ);
    const words = new Uint32Array(out.getMappedRange());
    let best: number | null = null;
    let bestD = Infinity;
    for (let j = 0; j < h; j += 1)
      for (let i = 0; i < w; i += 1) {
        const id = words[(j * bytesPerRow) / 4 + i] ?? 0;
        const d = (x0 + i - px) ** 2 + (y0 + j - py) ** 2;
        if (id > 0 && d < bestD) {
          bestD = d;
          best = id - 1;
        }
      }
    out.unmap();
    out.destroy();
    tex.destroy();
    return { pixel: best, emitter: best === null || g.emitter === null ? null : (g.emitter[best] ?? null) };
  };

  /** Writes `data` into `buf` (growing it), padding a trailing partial word without copying the bulk. */
  const writePadded = (buf: GPUBuffer, data: Uint8Array): GPUBuffer => {
    let b = buf;
    if (b.size < align4(data.byteLength)) {
      b.destroy();
      b = storage(data.byteLength * 1.25);
    }
    const whole = data.byteLength & ~3;
    if (whole > 0) device.queue.writeBuffer(b, 0, data.buffer, data.byteOffset, whole);
    const rest = data.byteLength - whole;
    if (rest > 0) {
      const tail = new Uint8Array(4);
      tail.set(data.subarray(whole));
      device.queue.writeBuffer(b, whole, tail);
    }
    return b;
  };

  return {
    kind: 'webgpu',
    setTheme: (t) => {
      theme = t;
    },
    setQuality: (q) => {
      const changed =
        q.bloom !== quality.bloom || q.bloomScale !== quality.bloomScale || q.bloomLevels !== quality.bloomLevels;
      quality = q;
      if (changed && hdr !== null) rebuildTargets();
    },
    setGeometry: (g) => {
      geometry = g;
      bulbM = estimateBulbM(g);
      const pos = g.pos ?? new Float32Array(g.len * 3).fill(Number.NaN);
      posBuf.destroy();
      posBuf = storage(pos.byteLength);
      device.queue.writeBuffer(posBuf, 0, pos.buffer, pos.byteOffset, pos.byteLength);
      const emit = g.emitter ?? new Uint32Array(g.len);
      emitBuf.destroy();
      emitBuf = storage(emit.byteLength);
      device.queue.writeBuffer(emitBuf, 0, emit.buffer, emit.byteOffset, emit.byteLength);
      xformCount = Math.max(1, g.emitters.length);
      const init = new Float32Array(xformCount * 16);
      for (let e = 0; e < xformCount; e += 1)
        init[e * 16] = init[e * 16 + 5] = init[e * 16 + 10] = init[e * 16 + 15] = 1;
      xformBuf.destroy();
      xformBuf = storage(init.byteLength);
      device.queue.writeBuffer(xformBuf, 0, init);
      xformSet.clear();
    },
    uploadColours: (frame: ColourFrame) => {
      colBuf = writePadded(colBuf, frame.data);
      colFrame = {
        first: frame.first,
        count: frame.count,
        decimate: Math.max(1, frame.decimate),
        format: FORMAT_CODE[frame.format],
      };
    },
    setEmitterTransform: (emitter, mat4) => {
      if (emitter < 0 || emitter >= xformCount) return;
      const m = mat4 ?? new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
      if (mat4 === null) xformSet.delete(emitter);
      else xformSet.add(emitter);
      device.queue.writeBuffer(xformBuf, emitter * 64, m.buffer, m.byteOffset, 64);
    },
    setOverlay: (layer, ranges, color) => {
      if (ranges.length === 0) overlays.delete(layer);
      else overlays.set(layer, { ranges, color });
    },
    render,
    pick,
    resize: (w, h, dpr) => {
      width = Math.max(1, Math.round(w * dpr));
      height = Math.max(1, Math.round(h * dpr));
      dprCur = dpr;
      canvas.width = width;
      canvas.height = height;
      if (hdr !== null) rebuildTargets();
    },
    gpuTimeMs: () => gpuMs,
    takeGpuSamplesMs: () => {
      const out = gpuSamples;
      gpuSamples = [];
      return out;
    },
    dispose: () => {
      hdr?.destroy();
      bloom.forEach((t) => {
        t.destroy();
      });
      for (const b of [posBuf, emitBuf, xformBuf, colBuf, gridBuf, ...uniformPool]) b.destroy();
      queryBuf?.destroy();
      readBuf?.destroy();
      querySet?.destroy();
      device.destroy();
      geometry = null;
    },
  };
}
