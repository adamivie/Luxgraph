import { describe, expect, it, vi } from 'vitest';

import { type ColourFrame, type FrameParams, type RendererBackend } from './backend/types';
import {
  cameraMatrices,
  DEFAULT_CAMERA,
  easeStandard,
  frameBounds,
  lerpCamera,
  orbit,
  pan,
  presetView,
  zoomAt,
} from './camera';
import { PixelGeometryCache, type GeometryKey } from './geometryCache';
import { encodeLxpg, isLxpgError, LXPG_HEADER_LEN, LxpgField, lxpgFieldsQuery, parseLxpg } from './lxpg';
import { project } from './mat4';
import { EmitterBvh, pointInPolygon } from './picking';
import { type MainToViewport, type ViewportInit, type ViewportToMain } from './protocol';
import { HYSTERESIS_MS, mergeRanges, PreviewQualityController, type QualityInputs, qualityFor } from './quality';
import { createViewportRuntime } from './runtime';
import { gradientColours, syntheticColours, syntheticStage } from './synthetic';

function line(n: number, z = 0): { pos: Float32Array; emitter: Uint32Array } {
  const pos = new Float32Array(n * 3);
  for (let i = 0; i < n; i += 1) {
    pos[i * 3] = i / Math.max(1, n - 1) - 0.5;
    pos[i * 3 + 1] = 1;
    pos[i * 3 + 2] = z;
  }
  return { pos, emitter: new Uint32Array(n) };
}

describe('lxpg', () => {
  it('round-trips the v1 layout written by lux-api', () => {
    const { pos, emitter } = line(5);
    emitter.set([0, 0, 0, 1, 1]);
    const flags = Uint8Array.from([0, 1, 0, 8, 0]);
    const buf = encodeLxpg({
      topo: 7n,
      geom: 9n,
      pos,
      emitter,
      flags,
      emitters: [
        { first: 0, len: 3, bulbM: 0, colorRgb: 0xffffff, kind: 0 },
        { first: 3, len: 2, bulbM: 0.03, colorRgb: 0xff0000, kind: 0 },
      ],
    });
    expect(buf.byteLength).toBe(LXPG_HEADER_LEN + 5 * 12 + 5 * 4 + 5 + 2 * 20);
    const g = parseLxpg(buf);
    if (isLxpgError(g)) throw new Error(g.kind);
    expect(g.topoVersion).toBe(7n);
    expect(g.len).toBe(5);
    expect([...(g.emitter ?? [])]).toEqual([0, 0, 0, 1, 1]);
    expect([...(g.flags ?? [])]).toEqual([0, 1, 0, 8, 0]);
    expect(g.emitters[1]).toMatchObject({ first: 3, len: 2, colorRgb: 0xff0000 });
    expect(g.emitters[1]?.bulbM).toBeCloseTo(0.03);
    expect(g.pos?.[3]).toBeCloseTo(-0.25);
    expect(g.posLocal).toBeNull();
  });
  it('rejects bad blobs without reading out of bounds', () => {
    const buf = encodeLxpg({
      topo: 1n,
      geom: 1n,
      pos: new Float32Array(30),
      emitter: new Uint32Array(10),
      emitters: [],
    });
    expect(parseLxpg(buf.slice(0, 40))).toMatchObject({ kind: 'truncated' });
    expect(parseLxpg(new ArrayBuffer(4))).toMatchObject({ kind: 'truncated' });
    const bad = buf.slice(0);
    new Uint8Array(bad)[0] = 0;
    expect(parseLxpg(bad)).toEqual({ kind: 'bad_magic' });
    const ver = buf.slice(0);
    new DataView(ver).setUint16(4, 2, true);
    expect(parseLxpg(ver)).toEqual({ kind: 'unsupported_version', version: 2 });
  });
  it('pads after flags when B2 sections follow and copies misaligned views', () => {
    const len = 3;
    const fields = LxpgField.flags | LxpgField.node;
    const buf = new ArrayBuffer(LXPG_HEADER_LEN + 4 + len * 4);
    const dv = new DataView(buf);
    [0x4c, 0x58, 0x50, 0x47].forEach((b, i) => {
      dv.setUint8(i, b);
    });
    dv.setUint16(4, 1, true);
    dv.setUint16(6, fields, true);
    dv.setUint32(24, len, true);
    new Uint32Array(buf, LXPG_HEADER_LEN + 4, 3).set([5, 6, 7]);
    const g = parseLxpg(buf);
    if (isLxpgError(g)) throw new Error(g.kind);
    expect([...(g.node ?? [])]).toEqual([5, 6, 7]);
  });
  it('builds the fields query in bit order', () => {
    expect(lxpgFieldsQuery(['flags', 'pos', 'posLocal', 'emitter'])).toBe('pos,emitter,flags,pos_local');
    expect(lxpgFieldsQuery(['uv', 'nativeXy'])).toBe('native_xy,uv');
  });
});

describe('camera', () => {
  const bounds = { min: [-5, 0, -1], max: [5, 4, 1] } as const;
  it('front view looks down −Z and frames the bounds', () => {
    const c = presetView('front', bounds, 16 / 9);
    expect(c.eye[2]).toBeGreaterThan(c.target[2]);
    const m = cameraMatrices(c, 16 / 9, 'neg_one_to_one');
    for (const [x, y] of [
      [-5, 0],
      [5, 4],
    ] as const) {
      const p = project(m.viewProj, x, y, 0);
      expect(p).not.toBeNull();
      expect(Math.abs(p?.[0] ?? 9)).toBeLessThanOrEqual(1);
      expect(Math.abs(p?.[1] ?? 9)).toBeLessThanOrEqual(1);
    }
  });
  it('perspective frames, orbits, pans and zooms', () => {
    const c = frameBounds(DEFAULT_CAMERA, bounds, 1.6);
    const m = cameraMatrices(c, 1.6, 'zero_to_one');
    const centre = project(m.viewProj, 0, 2, 0);
    expect(centre?.[0]).toBeCloseTo(0, 4);
    expect(centre?.[2]).toBeGreaterThan(0);
    const o = orbit(c, 100, 0);
    expect(o.target).toEqual(c.target);
    const dist = (x: typeof c): number => Math.hypot(...x.eye.map((v, i) => v - (x.target[i] ?? 0)));
    expect(dist(o)).toBeCloseTo(dist(c), 5);
    const p = pan(c, 50, 0, 800);
    expect(p.target[0]).not.toBeCloseTo(c.target[0], 3);
    const z = zoomAt(c, -500, 0, 0);
    expect(dist(z)).toBeLessThan(dist(c));
    const ortho = zoomAt(presetView('front', bounds, 1), 500, 0.5, 0.5, 1);
    expect(ortho.orthoHalfHeightM).toBeGreaterThan(presetView('front', bounds, 1).orthoHalfHeightM);
  });
  it('eases and interpolates', () => {
    expect(easeStandard(0)).toBeCloseTo(0);
    expect(easeStandard(1)).toBeCloseTo(1);
    expect(easeStandard(0.5)).toBeGreaterThan(0.5);
    const a = presetView('front', bounds, 1);
    const b = presetView('top', bounds, 1);
    expect(lerpCamera(a, b, 0)).toBe(a);
    expect(lerpCamera(a, b, 1)).toBe(b);
  });
});

describe('picking', () => {
  const a = line(10, 0);
  const pos = new Float32Array(40 * 3);
  pos.set(a.pos);
  for (let i = 10; i < 40; i += 1) {
    pos[i * 3] = 3;
    pos[i * 3 + 1] = (i - 10) * 0.1;
    pos[i * 3 + 2] = 0;
  }
  const emitters = [
    { first: 0, len: 10, bulbM: 0, colorRgb: 0, kind: 0 },
    { first: 10, len: 30, bulbM: 0, colorRgb: 0, kind: 0 },
  ];
  const bvh = new EmitterBvh(emitters, pos);
  const cam = cameraMatrices(presetView('front', { min: [-1, 0, -1], max: [4, 3, 1] }, 1), 1, 'neg_one_to_one');
  it('hovers, marquees and lassos emitters', () => {
    const p0 = project(cam.viewProj, pos[12] ?? 0, 1, 0);
    expect(bvh.hover(p0?.[0] ?? 0, p0?.[1] ?? 0, cam)).toBe(0);
    const p1 = project(cam.viewProj, 3, 1.5, 0);
    expect(bvh.hover(p1?.[0] ?? 0, p1?.[1] ?? 0, cam)).toBe(1);
    expect([...bvh.marquee(-1, -1, 1, 1, cam)]).toEqual([0, 1]);
    const q = p1 ?? [0, 0, 0];
    expect([...bvh.marquee(q[0] - 0.05, q[1] - 0.05, q[0] + 0.05, q[1] + 0.05, cam)]).toEqual([1]);
    expect(pointInPolygon(0, 0, Float32Array.from([-1, -1, 1, -1, 1, 1, -1, 1]))).toBe(true);
    expect([...bvh.lasso(Float32Array.from([-1, -1, 1, -1, 1, 1, -1, 1]), cam)]).toEqual([0, 1]);
  });
});

describe('quality controller', () => {
  const base: QualityInputs = {
    pixels: 1_000_000,
    visible: 1_000_000,
    density: 1,
    link: 'local',
    tier: 2,
    hidden: false,
    battery: false,
    gesture: false,
    focusRanges: null,
    nowMs: 0,
  };
  it('chooses decimation by budget and applies hysteresis', () => {
    const q = new PreviewQualityController(base);
    expect(q.choice).toMatchObject({ rateHz: 30, decimate: 1, encoding: 'raw', format: 'rgb8' });
    expect(q.update({ ...base, tier: 0, nowMs: 100 }).decimate).toBe(1);
    expect(q.update({ ...base, tier: 0, nowMs: HYSTERESIS_MS + 1 }).decimate).toBe(10);
    expect(q.update({ ...base, tier: 2, gesture: true, nowMs: 10 * HYSTERESIS_MS }).decimate).toBe(10);
    expect(q.update({ ...base, hidden: true, nowMs: 10 * HYSTERESIS_MS + 1 }).rateHz).toBe(0);
    expect(q.update({ ...base, link: 'wan', nowMs: 20 * HYSTERESIS_MS })).toMatchObject({
      rateHz: 15,
      format: 'rgb565',
      encoding: 'delta_lz4',
    });
  });
  it('steps down on slow frames and back up after headroom', () => {
    const q = new PreviewQualityController(base);
    for (let t = 0; t <= 2100; t += 100) q.reportFrame(25, 5, t);
    expect(q.level).toBe(1);
    expect(q.viewportQuality(2).bloomScale).toBe(0.25);
    for (let t = 3000; t <= 13_100; t += 100) q.reportFrame(5, 3, t);
    expect(q.level).toBe(0);
    expect(qualityFor(0).bloom).toBe(false);
  });
  it('merges focus ranges to four', () => {
    expect(
      mergeRanges(
        [
          [0, 10],
          [12, 20],
          [100, 110],
          [200, 210],
          [300, 310],
          [5, 11],
        ],
        4,
      ),
    ).toEqual([
      [0, 20],
      [100, 110],
      [200, 210],
      [300, 310],
    ]);
  });
});

describe('synthetic', () => {
  it('is deterministic and parses', () => {
    const a = syntheticStage({ pixels: 10_000, props: 5, seed: 3 });
    const b = syntheticStage({ pixels: 10_000, props: 5, seed: 3 });
    expect(new Uint8Array(a.lxpg)).toEqual(new Uint8Array(b.lxpg));
    const g = parseLxpg(a.lxpg);
    if (isLxpgError(g)) throw new Error(g.kind);
    expect(g.len).toBe(10_000);
    expect(g.emitters.length).toBe(6);
    expect(g.emitters.reduce((n, e) => n + e.len, 0)).toBe(10_000);
    const c1 = new Uint8Array(5000 * 3);
    const c2 = new Uint8Array(5000 * 3);
    syntheticColours(10_000, 2, 4, c1);
    syntheticColours(10_000, 2, 4, c2);
    expect(c1).toEqual(c2);
    expect(Math.max(...c1)).toBe(255);
    const grad = new Uint8Array(9);
    gradientColours(3, grad);
    expect([...grad]).toEqual([255, 0, 0, 128, 255, 128, 0, 0, 255]);
  });
});

describe('geometry cache', () => {
  const key = (geom: bigint, topo = 1n): GeometryKey => ({
    project: 'p',
    topo,
    geom,
    canvas: null,
    fields: ['pos', 'emitter'],
  });
  it('shares in-flight requests and aborts superseded ones', async () => {
    const signals: AbortSignal[] = [];
    const fetch = vi.fn((_k: GeometryKey, signal: AbortSignal) => {
      signals.push(signal);
      return new Promise<ArrayBuffer>((resolve) => {
        setTimeout(() => {
          resolve(new ArrayBuffer(8));
        }, 5);
      });
    });
    const cache = new PixelGeometryCache(fetch, { maxEntries: 2, settleMs: 0 });
    const a = cache.get(key(1n));
    expect(cache.get(key(1n))).toBe(a);
    const b = cache.get(key(2n));
    expect(signals[0]?.aborted).toBe(true);
    await expect(a).rejects.toThrow();
    await expect(b).resolves.toBeInstanceOf(ArrayBuffer);
    expect(cache.peek(key(2n))).not.toBeNull();
    cache.dispose();
  });
  it('retries failures and notifies layout listeners', async () => {
    vi.useFakeTimers();
    let calls = 0;
    const cache = new PixelGeometryCache(
      () => {
        calls += 1;
        return calls < 2 ? Promise.reject(new Error('503')) : Promise.resolve(new ArrayBuffer(4));
      },
      { maxEntries: 4, settleMs: 250 },
    );
    const seen: bigint[] = [];
    cache.subscribe((k) => seen.push(k.geom));
    cache.onLayout(key(1n));
    await vi.advanceTimersByTimeAsync(300);
    expect(calls).toBe(2);
    expect(seen).toEqual([1n]);
    cache.onLayout(key(2n));
    await vi.advanceTimersByTimeAsync(100);
    expect(seen).toEqual([1n]);
    await vi.advanceTimersByTimeAsync(200);
    expect(seen).toEqual([1n, 2n]);
    cache.dispose();
    vi.useRealTimers();
  });
});

describe('runtime', () => {
  function fakeBackend(): RendererBackend & { frames: FrameParams[]; colours: ColourFrame[] } {
    const frames: FrameParams[] = [];
    const colours: ColourFrame[] = [];
    return {
      kind: 'webgl2',
      frames,
      colours,
      setTheme: () => undefined,
      setQuality: () => undefined,
      setGeometry: () => undefined,
      uploadColours: (f) => colours.push(f),
      setEmitterTransform: () => undefined,
      setOverlay: () => undefined,
      render: (p) => frames.push(p),
      pick: () => Promise.resolve({ pixel: 4, emitter: 0 }),
      resize: () => undefined,
      gpuTimeMs: () => 1,
      dispose: () => undefined,
    };
  }

  it('renders on demand, returns pixel buffers and answers picks', async () => {
    const out: ViewportToMain[] = [];
    const queue: (() => void)[] = [];
    const backend = fakeBackend();
    const rt = createViewportRuntime((m) => out.push(m), {
      backends: { webgl2: () => Promise.resolve(backend) },
      schedule: (cb) => queue.push(cb),
    });
    const canvas = { addEventListener: () => undefined } as unknown as ViewportInit['canvas'];
    const init: ViewportInit = {
      canvas,
      backend: 'webgl2',
      dpr: 1,
      width: 400,
      height: 300,
      quality: qualityFor(2),
      theme: {
        background: [0, 0, 0],
        gridMinor: [1, 1, 1, 0.1],
        gridMajor: [1, 1, 1, 0.2],
        selection: [0, 1, 1],
        hover: [1, 1, 0],
        unlitBulb: [0.2, 0.2, 0.2],
        wireIn: [0, 1, 0],
        wireEnd: [1, 0, 0],
        offline: [0.5, 0.5, 0.5],
        degraded: [1, 0.5, 0],
      },
      camera: DEFAULT_CAMERA,
      glassCopy: false,
    };
    rt.handle({ t: 'init', init });
    await Promise.resolve();
    await Promise.resolve();
    expect(out[0]).toEqual({ t: 'ready', backend: 'webgl2' });
    const s = syntheticStage({ pixels: 1000, props: 2, seed: 1 });
    rt.handle({ t: 'geometry', topo: s.topo, geom: s.geom, lxpg: s.lxpg });
    expect(out.some((m) => m.t === 'geometryReady')).toBe(true);
    const data = new ArrayBuffer(1000 * 3);
    const msg: MainToViewport = {
      t: 'pixels',
      epoch: 1,
      format: 'rgb8',
      first: 0,
      count: 1000,
      decimate: 1,
      data,
      stale: false,
    };
    rt.handle(msg);
    // A newer frame before the next draw supersedes it: the old buffer goes straight back.
    const newer = new ArrayBuffer(1000 * 3);
    rt.handle({ ...msg, data: newer });
    expect(out.filter((m) => m.t === 'pixelsDone')).toEqual([{ t: 'pixelsDone', data }]);
    while (queue.length > 0) queue.shift()?.();
    expect(backend.frames.length).toBe(1);
    // Only the newest frame is uploaded, once; its buffer is held until the next upload.
    expect(backend.colours).toHaveLength(1);
    expect(out.filter((m) => m.t === 'pixelsDone')).toHaveLength(1);
    rt.handle({ ...msg, data: new ArrayBuffer(1000 * 3) });
    while (queue.length > 0) queue.shift()?.();
    expect(out.filter((m) => m.t === 'pixelsDone').at(-1)).toEqual({ t: 'pixelsDone', data: newer });
    expect(backend.colours).toHaveLength(2);
    const drawn = backend.frames.length;
    // Nothing changed: no further frame is scheduled.
    expect(queue).toHaveLength(0);
    rt.handle({
      t: 'input',
      ev: { type: 'wheel', x: 200, y: 150, buttons: 0, shift: false, alt: false, ctrl: false, deltaY: -100 },
    });
    while (queue.length > 0) queue.shift()?.();
    expect(backend.frames.length).toBe(drawn + 1);
    expect(out.some((m) => m.t === 'camera')).toBe(true);
    rt.handle({ t: 'pick', id: 7, x: 10, y: 10 });
    await Promise.resolve();
    expect(out.find((m) => m.t === 'picked')).toEqual({ t: 'picked', id: 7, pixel: 4, emitter: 0 });
    rt.handle({ t: 'pickRect', id: 8, x0: 0, y0: 0, x1: 400, y1: 300 });
    const rect = out.find((m) => m.t === 'pickedRect');
    expect(rect?.t === 'pickedRect' ? rect.emitters.length : 0).toBeGreaterThan(0);
    rt.dispose();
  });
});
