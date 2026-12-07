/**
 * LZ4 *block* format decoder (no frame header, no size prefix) — the format
 * `lz4_flex::block::compress` produces on the engine (01 §10.8).
 *
 * Why pure TypeScript and not wasm `lz4_flex` (07 §3.2): the build machines for
 * this wave have no `wasm32-unknown-unknown` target or `wasm-pack`, and a wasm
 * module would add a toolchain to the Studio CI on three OSes. The block format
 * is small and fully specified, so this decoder is written to the spec,
 * bounds-checks every read and write (errors are values; corrupt input can
 * never write outside `dst` or loop forever), allocates nothing, and is
 * cross-checked against vectors produced by `lz4_flex` 0.14.2 itself
 * (`tests/fixtures/lz4/`). Should profiling show the JS path is the bottleneck
 * for multi-megapixel streams, a wasm build can replace this function behind
 * the same signature; the vectors stay the contract.
 *
 * Format (per sequence): token byte = (literal length << 4) | (match length − 4);
 * a nibble of 15 continues with bytes of 255 until a byte < 255; then the
 * literals; then (except for the last sequence) a little-endian u16 offset ≥ 1
 * and the match, which may overlap its own output (RLE).
 */

export const LZ4_MIN_MATCH = 4;

/** Decode failures, as negative return codes. */
export const Lz4Error = {
  /** Input ended inside a sequence. */
  truncated: -1,
  /** Output would exceed the destination window. */
  overflow: -2,
  /** Match offset 0 or before the start of the output. */
  badOffset: -3,
} as const;
export type Lz4ErrorCode = (typeof Lz4Error)[keyof typeof Lz4Error];

export function lz4ErrorName(code: number): 'truncated' | 'overflow' | 'bad_offset' | 'unknown' {
  switch (code) {
    case Lz4Error.truncated:
      return 'truncated';
    case Lz4Error.overflow:
      return 'overflow';
    case Lz4Error.badOffset:
      return 'bad_offset';
    default:
      return 'unknown';
  }
}

/**
 * Decompresses the block `src[srcStart, srcEnd)` into `dst[dstStart, dstEnd)`.
 * Returns the number of bytes written (≥ 0) or a negative {@link Lz4Error}.
 * Callers that know the exact decompressed size must compare the result.
 */
export function lz4DecompressBlock(
  src: Uint8Array,
  srcStart: number,
  srcEnd: number,
  dst: Uint8Array,
  dstStart: number,
  dstEnd: number,
): number {
  if (srcStart < 0 || srcEnd > src.length || srcStart > srcEnd) return Lz4Error.truncated;
  if (dstStart < 0 || dstEnd > dst.length || dstStart > dstEnd) return Lz4Error.overflow;
  let s = srcStart;
  let d = dstStart;
  if (s === srcEnd) return Lz4Error.truncated; // an empty block is encoded as one zero token
  for (;;) {
    if (s >= srcEnd) return Lz4Error.truncated;
    const token = src[s++] ?? 0;

    // Literals.
    let litLen = token >>> 4;
    if (litLen === 15) {
      let b = 255;
      while (b === 255) {
        if (s >= srcEnd) return Lz4Error.truncated;
        b = src[s++] ?? 0;
        litLen += b;
      }
    }
    if (litLen > 0) {
      if (s + litLen > srcEnd) return Lz4Error.truncated;
      if (d + litLen > dstEnd) return Lz4Error.overflow;
      if (litLen < 32) {
        // Short runs: a plain loop avoids allocating a subarray view.
        const end = s + litLen;
        while (s < end) dst[d++] = src[s++] ?? 0;
      } else {
        dst.set(src.subarray(s, s + litLen), d);
        s += litLen;
        d += litLen;
      }
    }
    // The last sequence has literals only.
    if (s === srcEnd) return d - dstStart;

    // Match.
    if (s + 2 > srcEnd) return Lz4Error.truncated;
    const offset = (src[s] ?? 0) | ((src[s + 1] ?? 0) << 8);
    s += 2;
    if (offset === 0 || offset > d - dstStart) return Lz4Error.badOffset;
    let matchLen = token & 15;
    if (matchLen === 15) {
      let b = 255;
      while (b === 255) {
        if (s >= srcEnd) return Lz4Error.truncated;
        b = src[s++] ?? 0;
        matchLen += b;
      }
    }
    matchLen += LZ4_MIN_MATCH;
    if (d + matchLen > dstEnd) return Lz4Error.overflow;
    let from = d - offset;
    if (offset >= matchLen) {
      dst.copyWithin(d, from, from + matchLen);
      d += matchLen;
    } else {
      // Overlapping copy (run-length style): must go byte by byte.
      const end = d + matchLen;
      while (d < end) dst[d++] = dst[from++] ?? 0;
    }
  }
}
