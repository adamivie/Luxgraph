import { describe, expect, it } from 'vitest';

import { gaussianBlurRGBA, gaussianKernel, saturateRGBA } from './blur';
import { placeFloating } from './position';
import { copySigma } from './viewportCopy';

const vp = { width: 1000, height: 800 };
const opts = { side: 'top' as const, align: 'center' as const, offset: 8, margin: 8 };

describe('placeFloating', () => {
  it('places above, centred', () => {
    const p = placeFloating({ left: 400, top: 400, width: 100, height: 30 }, { width: 200, height: 50 }, vp, opts);
    expect(p).toEqual({ left: 350, top: 342, side: 'top' });
  });

  it('flips below when there is no room above, and clamps to the viewport', () => {
    const p = placeFloating({ left: 0, top: 10, width: 40, height: 20 }, { width: 200, height: 50 }, vp, opts);
    expect(p.side).toBe('bottom');
    expect(p.top).toBe(38);
    expect(p.left).toBe(8);
  });
});

describe('viewport-copy blur', () => {
  it('kernel is normalised and symmetric', () => {
    const k = gaussianKernel(4.5);
    expect(k.reduce((s, v) => s + v, 0)).toBeCloseTo(1, 5);
    expect(k[0]).toBeCloseTo(k[k.length - 1] ?? -1, 9);
    expect(copySigma()).toBeCloseTo(4.5, 9);
  });

  it('blurs a point into its neighbours, preserving energy', () => {
    const w = 15;
    const data = new Uint8ClampedArray(w * w * 4);
    const centre = (7 * w + 7) * 4;
    data[centre] = 255;
    for (let i = 3; i < data.length; i += 4) data[i] = 255;
    gaussianBlurRGBA(data, w, w, 1);
    expect(data[centre]).toBeLessThan(255);
    expect(data[centre + 4]).toBeGreaterThan(0);
    let sum = 0;
    for (let i = 0; i < data.length; i += 4) sum += data[i] ?? 0;
    expect(Math.abs(sum - 255)).toBeLessThan(15);
  });

  it('saturate(1) is identity; saturate(0) is grey', () => {
    const d = new Uint8ClampedArray([200, 100, 50, 255]);
    saturateRGBA(d, 1);
    expect([...d]).toEqual([200, 100, 50, 255]);
    saturateRGBA(d, 0);
    expect(d[0]).toBe(d[1]);
    expect(d[1]).toBe(d[2]);
  });
});
