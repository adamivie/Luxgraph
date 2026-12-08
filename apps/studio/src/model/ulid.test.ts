import { describe, expect, it } from 'vitest';

import { newUlid, ULID_RE } from './ulid';

describe('newUlid', () => {
  it('encodes the timestamp and 80 random bits as 26 Crockford characters', () => {
    // Spec example timestamp: 1469918176385 ms → "01ARYZ6S41".
    const zero = newUlid(1_469_918_176_385, (n) => new Uint8Array(n));
    expect(zero).toBe('01ARYZ6S410000000000000000');
    const ones = newUlid(0, (n) => new Uint8Array(n).fill(0xff));
    expect(ones).toBe('0000000000ZZZZZZZZZZZZZZZZ');
    // 0x01 0x23 … : bit-exact base32 of the random part.
    const bytes = Uint8Array.from([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23]);
    expect(newUlid(0, () => bytes).slice(10)).toBe('04HMASW9NF6YY093');
  });

  it('makes canonical, unique ids with the default sources', () => {
    const ids = new Set(Array.from({ length: 1000 }, () => newUlid()));
    expect(ids.size).toBe(1000);
    for (const id of ids) expect(id).toMatch(ULID_RE);
  });

  it('refuses timestamps outside 48 bits', () => {
    expect(() => newUlid(-1)).toThrow(RangeError);
    expect(() => newUlid(2 ** 48)).toThrow(RangeError);
    expect(newUlid(2 ** 48 - 1, (n) => new Uint8Array(n)).slice(0, 10)).toBe('7ZZZZZZZZZ');
  });
});
