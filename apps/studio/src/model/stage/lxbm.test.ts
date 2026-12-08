import { describe, expect, it } from 'vitest';

import { decodeLxbm, encodeLxbm, isLxbmError } from './lxbm';

describe('LXBM buffer maps', () => {
  it('decodes the engine layout (little-endian header, 8-byte entries)', () => {
    // Bytes as `lux-api` `encode_lxbm(3, 2, [(10,[0,0]), (11,[2,1])])` writes them.
    const bytes = new Uint8Array([
      0x4c, 0x58, 0x42, 0x4d, 3, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 11, 0, 0, 0, 2, 0, 1, 0,
    ]);
    const m = decodeLxbm(bytes.buffer);
    if (isLxbmError(m)) throw new Error(m.error);
    expect([m.w, m.h]).toEqual([3, 2]);
    expect([...m.pixel]).toEqual([10, 11]);
    expect([...m.x]).toEqual([0, 2]);
    expect([...m.y]).toEqual([0, 1]);
    expect(
      new Uint8Array(
        encodeLxbm(3, 2, [
          [10, 0, 0],
          [11, 2, 1],
        ]),
      ),
    ).toEqual(bytes);
  });

  it('refuses short, foreign and inconsistent blobs', () => {
    expect(decodeLxbm(new ArrayBuffer(4))).toEqual({ error: 'short' });
    expect(decodeLxbm(new Uint8Array(16).buffer)).toEqual({ error: 'bad_magic' });
    const b = new Uint8Array(encodeLxbm(1, 1, [[0, 0, 0]]));
    expect(decodeLxbm(b.slice(0, 20).buffer)).toEqual({ error: 'length' });
  });
});
