import { readFileSync } from 'node:fs';

import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { lz4CompressBlock, xorshift32 } from '../mock-engine/lxb1Encoder';
import { Lz4Error, lz4DecompressBlock } from '../../src/preview/lz4';

interface Vector {
  readonly name: string;
  readonly rawLen: number;
  readonly rawFnv1a: number;
  readonly lz4: string;
}

/** Vectors produced by `lz4_flex::compress` 0.14.2 (the engine's crate); see tests/fixtures/lz4/generate.rs.txt. */
const vectors = JSON.parse(
  readFileSync(new URL('../fixtures/lz4/lz4_flex-0.14.2.vectors.json', import.meta.url), 'utf8'),
) as Vector[];

function fromHex(h: string): Uint8Array {
  const out = new Uint8Array(h.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(h.slice(i * 2, i * 2 + 2), 16);
  return out;
}

function fnv1a(b: Uint8Array): number {
  let h = 0x811c9dc5;
  for (const x of b) h = Math.imul(h ^ x, 16777619) >>> 0;
  return h >>> 0;
}

/** The generator's inputs, re-created here (same algorithms as generate.rs.txt). */
function rawFor(name: string): Uint8Array {
  switch (name) {
    case 'empty':
      return new Uint8Array(0);
    case 'one':
      return Uint8Array.of(42);
    case 'short_text':
      return new TextEncoder().encode('hello hello hello hello world');
    case 'zeros_1000':
      return new Uint8Array(1000);
    case 'ramp_3000':
      return Uint8Array.from({ length: 3000 }, (_, i) => i % 251);
    case 'random_2048': {
      let x = 0x12345678;
      return Uint8Array.from({ length: 2048 }, () => {
        x = (x ^ (x << 13)) >>> 0;
        x = (x ^ (x >>> 17)) >>> 0;
        x = (x ^ (x << 5)) >>> 0;
        return x & 0xff;
      });
    }
    case 'pixels_rgb_10000': {
      const b = new Uint8Array(30000);
      for (let i = 0; i < 10000; i++) {
        const v = Math.floor(i / 7) & 0xff;
        b.set([v, (v * 3) & 0xff, 255 - v], i * 3);
      }
      return b;
    }
    case 'mixed_20000':
      return Uint8Array.from({ length: 20000 }, (_, i) =>
        Math.floor(i / 300) % 2 === 0 ? i % 7 : Math.imul(i, 2654435761) >>> 24,
      );
    default:
      throw new Error(`unknown vector ${name}`);
  }
}

describe('lz4 block decoder vs lz4_flex 0.14.2', () => {
  it.each(vectors.map((v) => [v.name, v] as const))('%s', (_name, v) => {
    const src = fromHex(v.lz4);
    const dst = new Uint8Array(v.rawLen);
    expect(lz4DecompressBlock(src, 0, src.length, dst, 0, dst.length)).toBe(v.rawLen);
    expect(fnv1a(dst)).toBe(v.rawFnv1a);
    expect([...dst]).toEqual([...rawFor(v.name)]);
  });

  it('reports overflow when the destination is too small', () => {
    const v = vectors.find((x) => x.name === 'zeros_1000');
    const src = fromHex(v?.lz4 ?? '');
    expect(lz4DecompressBlock(src, 0, src.length, new Uint8Array(999), 0, 999)).toBe(Lz4Error.overflow);
  });

  it('decodes at offsets inside larger buffers', () => {
    const v = vectors.find((x) => x.name === 'short_text');
    const block = fromHex(v?.lz4 ?? '');
    const src = new Uint8Array(block.length + 10);
    src.set(block, 7);
    const dst = new Uint8Array(100).fill(0xee);
    expect(lz4DecompressBlock(src, 7, 7 + block.length, dst, 20, 20 + 29)).toBe(29);
    expect(new TextDecoder().decode(dst.subarray(20, 49))).toBe('hello hello hello hello world');
    expect(dst[19]).toBe(0xee);
    expect(dst[49]).toBe(0xee);
  });
});

describe('lz4 errors are values', () => {
  it('detects truncation, bad offsets and empty input', () => {
    const dst = new Uint8Array(64);
    expect(lz4DecompressBlock(new Uint8Array(0), 0, 0, dst, 0, 64)).toBe(Lz4Error.truncated);
    // token says 5 literals, only 2 present
    expect(lz4DecompressBlock(Uint8Array.of(0x50, 1, 2), 0, 3, dst, 0, 64)).toBe(Lz4Error.truncated);
    // 1 literal then a match at offset 2 (> output so far)
    expect(lz4DecompressBlock(Uint8Array.of(0x10, 7, 2, 0), 0, 4, dst, 0, 64)).toBe(Lz4Error.badOffset);
    // offset 0 is invalid
    expect(lz4DecompressBlock(Uint8Array.of(0x10, 7, 0, 0), 0, 4, dst, 0, 64)).toBe(Lz4Error.badOffset);
    // match without its offset bytes
    expect(lz4DecompressBlock(Uint8Array.of(0x10, 7, 1), 0, 3, dst, 0, 64)).toBe(Lz4Error.truncated);
  });

  it('decodes overlapping (RLE) matches', () => {
    // 1 literal 'a', match offset 1 length 4+15+3 = 22 → 23 × 'a', then final empty literal run
    const src = Uint8Array.of(0x1f, 0x61, 1, 0, 3, 0x00);
    const dst = new Uint8Array(23);
    expect(lz4DecompressBlock(src, 0, src.length, dst, 0, 23)).toBe(23);
    expect(new TextDecoder().decode(dst)).toBe('a'.repeat(23));
  });

  it('never throws or writes outside the window on random input (fuzz)', () => {
    fc.assert(
      fc.property(fc.uint8Array({ maxLength: 300 }), fc.integer({ min: 0, max: 400 }), (src, n) => {
        const dst = new Uint8Array(n + 16).fill(0xa5);
        const r = lz4DecompressBlock(src, 0, src.length, dst, 8, 8 + n);
        expect(
          r === Lz4Error.truncated || r === Lz4Error.overflow || r === Lz4Error.badOffset || (r >= 0 && r <= n),
        ).toBe(true);
        for (let i = 0; i < 8; i++) expect(dst[i]).toBe(0xa5);
        for (let i = 8 + n; i < dst.length; i++) expect(dst[i]).toBe(0xa5);
      }),
      { numRuns: 2000 },
    );
  });
});

describe('test encoder round trip', () => {
  it('compress → decompress is the identity (property)', () => {
    fc.assert(
      fc.property(
        fc.oneof(
          fc.uint8Array({ maxLength: 4000 }),
          fc.array(fc.constantFrom(0, 1, 2, 255), { maxLength: 4000 }).map((a) => Uint8Array.from(a)),
        ),
        (raw) => {
          const c = lz4CompressBlock(raw);
          const out = new Uint8Array(raw.length);
          expect(lz4DecompressBlock(c, 0, c.length, out, 0, out.length)).toBe(raw.length);
          expect(out).toEqual(raw);
        },
      ),
      { numRuns: 300 },
    );
  });

  it('compresses large repetitive frames', () => {
    const rnd = xorshift32(7);
    const raw = Uint8Array.from({ length: 300_000 }, (_, i) => (i % 3000 < 1500 ? i & 0x3f : rnd() & 0xff));
    const c = lz4CompressBlock(raw);
    expect(c.length).toBeLessThan(raw.length * 0.75);
    const out = new Uint8Array(raw.length);
    expect(lz4DecompressBlock(c, 0, c.length, out, 0, out.length)).toBe(raw.length);
    expect(out).toEqual(raw);
  });
});
