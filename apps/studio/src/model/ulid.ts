/**
 * Entity ids for new document entities (props, groups, assemblies, canvases,
 * views, saved selections). The engine addresses every entity by a ULID
 * (`lux_core::id::Id<T>`: 48-bit millisecond timestamp + 80 random bits, 26
 * Crockford base32 characters, uppercase) and refuses anything else, so the
 * Studio generates real ULIDs (https://github.com/ulid/spec).
 */

const CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const TIME_CHARS = 10;
/** 2^48 − 1: the largest ULID timestamp. */
const MAX_TIME = 281_474_976_710_655;

/** A canonical ULID string matches this (first character ≤ 7: the value fits 128 bits). */
export const ULID_RE = /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/;

/** Random bytes source (tests inject a fixed one). */
export type RandomBytes = (n: number) => Uint8Array;

const cryptoBytes: RandomBytes = (n) => crypto.getRandomValues(new Uint8Array(n));

/**
 * A new ULID for `timeMs` (default now). Ids made in the same millisecond
 * differ by their 80 random bits; order within a millisecond is not
 * guaranteed (the engine only needs uniqueness).
 */
export function newUlid(timeMs: number = Date.now(), random: RandomBytes = cryptoBytes): string {
  if (!Number.isInteger(timeMs) || timeMs < 0 || timeMs > MAX_TIME) {
    throw new RangeError(`ULID time out of range: ${String(timeMs)}`);
  }
  let out = '';
  let t = timeMs;
  for (let i = 0; i < TIME_CHARS; i++) {
    out = (CROCKFORD[t % 32] ?? '0') + out;
    t = Math.floor(t / 32);
  }
  // 80 random bits = 16 characters of 5 bits, read MSB first from 10 bytes.
  const bytes = random(10);
  let acc = 0;
  let bits = 0;
  for (let i = 0; i < 10; i++) {
    acc = ((acc << 8) | (bytes[i] ?? 0)) & 0xfff;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += CROCKFORD[(acc >> bits) & 31] ?? '0';
    }
  }
  return out;
}
