import { describe, expect, it } from 'vitest';

import { crc32, encodeGreyPng, grainDataUri, grainPixels } from './noise';

const be32 = (b: Uint8Array, o: number): number =>
  (((b[o] ?? 0) << 24) | ((b[o + 1] ?? 0) << 16) | ((b[o + 2] ?? 0) << 8) | (b[o + 3] ?? 0)) >>> 0;

describe('grain texture', () => {
  it('is deterministic for a seed and differs between seeds', () => {
    expect(grainPixels(32, 7)).toEqual(grainPixels(32, 7));
    expect(grainPixels(32, 7)).not.toEqual(grainPixels(32, 8));
    expect(grainDataUri(16, 1)).toBe(grainDataUri(16, 1));
  });

  it('is high-pass: mean close to mid-grey', () => {
    const px = grainPixels(64, 3);
    const mean = px.reduce((s, v) => s + v, 0) / px.length;
    expect(Math.abs(mean - 128)).toBeLessThan(4);
  });

  it('crc32 matches the PNG reference value', () => {
    expect(crc32(new TextEncoder().encode('IEND'))).toBe(0xae426082);
  });

  it('encodes a valid PNG: signature, IHDR size, chunk CRCs', () => {
    const png = encodeGreyPng(grainPixels(8, 1), 8, 8);
    expect([...png.slice(0, 8)]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    let o = 8;
    const types: string[] = [];
    while (o < png.length) {
      const len = be32(png, o);
      const type = new TextDecoder().decode(png.slice(o + 4, o + 8));
      types.push(type);
      expect(be32(png, o + 8 + len)).toBe(crc32(png.slice(o + 4, o + 8 + len)));
      if (type === 'IHDR') {
        expect(be32(png, o + 8)).toBe(8);
        expect(be32(png, o + 12)).toBe(8);
      }
      o += 12 + len;
    }
    expect(types[0]).toBe('IHDR');
    expect(types.at(-1)).toBe('IEND');
    expect(grainDataUri(8, 1).startsWith('data:image/png;base64,')).toBe(true);
  });
});
