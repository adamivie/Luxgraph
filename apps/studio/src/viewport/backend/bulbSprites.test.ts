import { describe, expect, it } from 'vitest';

import { cameraMatrices, type CameraState } from '../camera';
import { emitterBoxes, minClipW, spriteFrame, type SpriteLimits, srgbTable, unionBox } from './bulbSprites';

const LIMITS: SpriteLimits = { maxPointSize: 511, maxViewport: [16384, 16384] };

/** Deterministic LCG in [0, 1). */
function rng(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

const clipW = (vp: ArrayLike<number>, p: readonly number[]): number =>
  (vp[3] ?? 0) * (p[0] ?? 0) + (vp[7] ?? 0) * (p[1] ?? 0) + (vp[11] ?? 0) * (p[2] ?? 0) + (vp[15] ?? 0);

const apply = (m: ArrayLike<number>, p: readonly number[]): number[] =>
  [0, 1, 2].map(
    (r) => (m[r] ?? 0) * (p[0] ?? 0) + (m[4 + r] ?? 0) * (p[1] ?? 0) + (m[8 + r] ?? 0) * (p[2] ?? 0) + (m[12 + r] ?? 0),
  );

const cam = (eye: [number, number, number]): CameraState => ({
  kind: 'perspective',
  eye,
  target: [0, 4, 0],
  up: [0, 1, 0],
  fovDeg: 45,
  orthoHalfHeightM: 3,
});

/** The bulb vertex shader's quad half-size in pixels (BULB_VS). */
function shaderQuadPx(worldR: number, proj11: number, h: number, w: number, halo: number): number {
  const trueR = (worldR * proj11 * 0.5 * h) / Math.max(w, 1e-4);
  return Math.max(trueR, 1.1) * halo;
}

describe('bulb point sprites', () => {
  it('bounds clip w from below over every bulb, through emitter transforms', () => {
    const r = rng(7);
    const n = 5000;
    const pos = new Float32Array(n * 3);
    const emitter = new Uint32Array(n);
    for (let i = 0; i < n; i += 1) {
      pos[i * 3] = r() * 10 - 5;
      pos[i * 3 + 1] = r() * 8;
      pos[i * 3 + 2] = r() * 6 - 3;
      emitter[i] = i % 3;
    }
    pos[7 * 3] = Number.NaN;
    const boxes = emitterBoxes(pos, emitter, n, 3);
    const vp = cameraMatrices(cam([6, 6, 24]), 1.6, 'neg_one_to_one').viewProj;
    // Emitter 1 rotated about Y and moved towards the camera.
    const c = Math.cos(0.7);
    const s = Math.sin(0.7);
    const m1 = new Float32Array([c, 0, -s, 0, 0, 1, 0, 0, s, 0, c, 0, 1, 0.5, 9, 1]);
    const models = new Map([[1, m1]]);
    let truth = Infinity;
    for (let i = 0; i < n; i += 1) {
      const p = [pos[i * 3] ?? 0, pos[i * 3 + 1] ?? 0, pos[i * 3 + 2] ?? 0];
      if (p.some(Number.isNaN)) continue;
      const m = models.get(emitter[i] ?? 0);
      truth = Math.min(truth, clipW(vp, m === undefined ? p : apply(m, p)));
    }
    let bound = Infinity;
    for (let e = 0; e < 3; e += 1) bound = Math.min(bound, minClipW(vp, boxes, e * 6, models.get(e) ?? null));
    expect(bound).toBeLessThanOrEqual(truth + 1e-4);
    // Tight: the box corners are within the bulbs' extent.
    expect(truth - bound).toBeLessThan(3);
    // Without transforms the union box bounds every bulb as it is.
    let plain = Infinity;
    for (let i = 0; i < n; i += 1) {
      const p = [pos[i * 3] ?? 0, pos[i * 3 + 1] ?? 0, pos[i * 3 + 2] ?? 0];
      if (!p.some(Number.isNaN)) plain = Math.min(plain, clipW(vp, p));
    }
    const union = minClipW(vp, unionBox(boxes), 0, null);
    expect(union).toBeLessThanOrEqual(plain + 1e-4);
    expect(plain - union).toBeLessThan(3);
    // An emitter without bulbs bounds nothing.
    expect(minClipW(vp, emitterBoxes(pos, emitter, n, 4), 18, null)).toBe(Infinity);
  });

  it('sizes the guard band to cover every sprite and keeps bulbs on the same pixels', () => {
    const W = 1440;
    const H = 860;
    const m = cameraMatrices(cam([6, 6, 24]), W / H, 'neg_one_to_one');
    const proj11 = m.proj[5] ?? 1;
    const worldR = 0.02 * 0.5;
    const r = rng(3);
    const pts = Array.from({ length: 2000 }, () => [r() * 20 - 10, r() * 8, r() * 10 - 5]);
    const minW = Math.min(...pts.map((p) => clipW(m.viewProj, p)));
    for (const halo of [2.6, 1]) {
      const f = spriteFrame(LIMITS, W, H, proj11, false, worldR, halo, 1.1, minW);
      expect(f).not.toBeNull();
      if (f === null) continue;
      for (const p of pts) {
        const w = clipW(m.viewProj, p);
        const quad = shaderQuadPx(worldR, proj11, H, w, halo);
        // Every sprite fits the device limit and the guard band.
        expect(2 * quad).toBeLessThanOrEqual(LIMITS.maxPointSize);
        expect(quad).toBeLessThan(f.guard);
      }
      // Window x of clip x through the enlarged viewport equals the plain mapping.
      for (const ndc of [-1.3, -1, -0.25, 0, 0.6, 1, 1.2]) {
        const plain = ((ndc + 1) * W) / 2;
        const guarded = ((ndc * f.scaleX + 1) * (W + 2 * f.guard)) / 2 - f.guard;
        expect(guarded).toBeCloseTo(plain, 6);
        const plainY = ((ndc + 1) * H) / 2;
        const guardedY = ((ndc * f.scaleY + 1) * (H + 2 * f.guard)) / 2 - f.guard;
        expect(guardedY).toBeCloseTo(plainY, 6);
      }
    }
  });

  it('falls back to quads when a sprite could exceed the device point size or reach behind the camera', () => {
    const proj11 = 2.414;
    // Close-up: a 2 cm bulb 5 cm from the camera is ~1100 px across.
    expect(spriteFrame(LIMITS, 1440, 900, proj11, false, 0.01, 2.6, 1.1, 0.05)).toBeNull();
    // A box straddling the camera plane.
    expect(spriteFrame(LIMITS, 1440, 900, proj11, false, 0.01, 2.6, 1.1, -3)).toBeNull();
    expect(spriteFrame(LIMITS, 1440, 900, proj11, false, 0.01, 2.6, 1.1, Number.NaN)).toBeNull();
    // A device without large points.
    expect(spriteFrame({ ...LIMITS, maxPointSize: 1 }, 1440, 900, proj11, false, 0.01, 2.6, 1.1, 20)).toBeNull();
    // A viewport limit the guard band would exceed.
    expect(
      spriteFrame({ ...LIMITS, maxViewport: [1441, 16384] }, 1440, 900, proj11, false, 0.01, 2.6, 1.1, 20),
    ).toBeNull();
    // At show distance the sprite is the 1.1 px minimum bulb with its halo.
    const f = spriteFrame(LIMITS, 1440, 900, proj11, false, 0.01, 2.6, 1.1, 20);
    expect(f?.guard).toBe(Math.ceil(1.1 * 2.6 * 1.01 + 0.5) + 1);
    // Orthographic: one radius everywhere, minW ignored.
    expect(spriteFrame(LIMITS, 1440, 900, 1 / 3, true, 0.01, 2.6, 1.1, Number.NaN)).not.toBeNull();
    expect(spriteFrame(LIMITS, 1440, 900, 1000, true, 0.01, 2.6, 1.1, Number.NaN)).toBeNull();
  });
});

describe('sRGB tables of the bulb vertex stage', () => {
  it('decode every 5-, 6- and 8-bit code exactly as the per-vertex formula did', () => {
    const toLinear = (c: number): number => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
    for (const max of [31, 63, 255]) {
      const t = srgbTable(max);
      expect(t.length % 4).toBe(0);
      expect(t.length).toBeGreaterThanOrEqual(max + 1);
      for (let i = 0; i <= max; i += 1) expect(t[i]).toBeCloseTo(Math.fround(toLinear(i / max)), 7);
      expect(t[0]).toBe(0);
      expect(t[max]).toBeCloseTo(1, 6);
    }
  });
});
