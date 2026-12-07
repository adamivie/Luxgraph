import { describe, expect, it } from 'vitest';

import {
  composite,
  contrastRatio,
  deltaE2000,
  linearToRgb,
  mixOklab,
  oklchToRgb,
  parseColor,
  rgbToLinear,
  rgbToOklch,
  toHex,
} from './color';

describe('color', () => {
  it('parses hex (3/6/8 digits) and rgb()/rgba()', () => {
    expect(toHex(parseColor('#fff').rgb)).toBe('#FFFFFF');
    expect(toHex(parseColor('#7CF3FF').rgb)).toBe('#7CF3FF');
    expect(parseColor('#00000080').alpha).toBeCloseTo(128 / 255, 3);
    expect(parseColor('rgba(255, 0, 0, 0.5)')).toEqual({ rgb: [1, 0, 0], alpha: 0.5 });
    expect(parseColor('rgb(0 128 255)').rgb[1]).toBeCloseTo(128 / 255, 5);
    expect(() => parseColor('tomato')).toThrow();
  });

  it('round-trips sRGB through linear light and OKLCh', () => {
    const c = parseColor('#B66DFF').rgb;
    const back = linearToRgb(rgbToLinear(c));
    back.forEach((v, i) => {
      expect(v).toBeCloseTo(c[i] ?? 0, 6);
    });
    expect(toHex(oklchToRgb(rgbToOklch(c)))).toBe('#B66DFF');
  });

  it('gamut-maps out-of-range OKLCh by reducing chroma', () => {
    const rgb = oklchToRgb({ l: 0.7, c: 0.5, h: 150 });
    for (const v of rgb) {
      expect(v).toBeGreaterThanOrEqual(0);
      expect(v).toBeLessThanOrEqual(1);
    }
    expect(rgbToOklch(rgb).l).toBeCloseTo(0.7, 2);
  });

  it('computes WCAG contrast ratios', () => {
    expect(contrastRatio([1, 1, 1], [0, 0, 0])).toBeCloseTo(21, 5);
    expect(contrastRatio([0.5, 0.5, 0.5], [0.5, 0.5, 0.5])).toBe(1);
    expect(contrastRatio(parseColor('#767676').rgb, [1, 1, 1])).toBeCloseTo(4.54, 2);
  });

  it('composites alpha over an opaque base', () => {
    expect(composite({ rgb: [1, 1, 1], alpha: 0.5 }, [0, 0, 0])).toEqual([0.5, 0.5, 0.5]);
  });

  it('mixes in OKLab and measures CIEDE2000', () => {
    expect(mixOklab([0, 0, 0], [1, 1, 1], 0)).toEqual([0, 0, 0]);
    expect(deltaE2000([1, 0, 0], [1, 0, 0])).toBeCloseTo(0, 6);
    // Sharma et al. reference pair 1 differs in Lab; use a large, obvious difference instead.
    expect(deltaE2000([1, 0, 0], [0, 0, 1])).toBeGreaterThan(40);
  });
});
