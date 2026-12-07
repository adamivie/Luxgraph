/**
 * Spec-exact LXB1 *encoder* (01 §10.8) for tests and the mock engine only —
 * the Studio never encodes LXB1. It produces what the engine's Preview thread
 * sends: 32-byte little-endian header, `pixels` sub-header, LZ4 block payloads
 * (`lz4_flex::block::compress` format: no size prefix), delta frames XORed
 * against the last keyframe before compression, and ≤ 1 MiB chunks.
 *
 * The LZ4 compressor obeys the block-format end rules (the last 5 bytes are
 * literals; no match starts in the last 12 bytes), so its output is also
 * decodable by reference LZ4 implementations. The Rust `lux-api` fixtures
 * (`fixtures/lxb1/`) remain the cross-language contract; this encoder lets the
 * TS suite run before they exist and generates large/randomized cases.
 */

export const HEADER_LEN = 32;
export const MAX_CHUNK = 1 << 20;

export const KIND = { pixels: 1, surface: 2, nodeTap: 3, values: 4, meters: 5, audio: 6, telemetryFrames: 7 } as const;
export const FLAG = { keyframe: 1, lz4: 2, delta: 4, lastChunk: 8, frozen: 16 } as const;
export const FORMAT = { rgb8: 1, rgb565: 2, rgbw8: 3, rgb16f: 4 } as const;
export const FORMAT_BPP: Record<number, number> = { 1: 3, 2: 2, 3: 4, 4: 6 };

export interface HeaderFields {
  kind: number;
  flags: number;
  streamId: number;
  seq: number;
  epochLo: number;
  frameTimeNs: bigint;
  payloadLen: number;
  chunkIndex: number;
  chunkCount: number;
}

export function encodeHeader(h: HeaderFields, out: Uint8Array = new Uint8Array(HEADER_LEN), at = 0): Uint8Array {
  const dv = new DataView(out.buffer, out.byteOffset + at, HEADER_LEN);
  out.set([0x4c, 0x58, 0x42, 0x31], at);
  dv.setUint8(4, h.kind);
  dv.setUint8(5, h.flags);
  dv.setUint16(6, h.streamId, true);
  dv.setUint32(8, h.seq >>> 0, true);
  dv.setUint32(12, h.epochLo >>> 0, true);
  dv.setBigUint64(16, h.frameTimeNs, true);
  dv.setUint32(24, h.payloadLen, true);
  dv.setUint16(28, h.chunkIndex, true);
  dv.setUint16(30, h.chunkCount, true);
  return out;
}

/** One complete message: header + payload. */
export function encodeMessage(h: Omit<HeaderFields, 'payloadLen'>, payload: Uint8Array): Uint8Array {
  const msg = new Uint8Array(HEADER_LEN + payload.length);
  encodeHeader({ ...h, payloadLen: payload.length }, msg, 0);
  msg.set(payload, HEADER_LEN);
  return msg;
}

/** Splits a frame payload into ≤ `maxChunk` messages (`lastChunk` flag on the final one). */
export function encodeChunked(
  h: Omit<HeaderFields, 'payloadLen' | 'chunkIndex' | 'chunkCount'>,
  payload: Uint8Array,
  maxChunk = MAX_CHUNK,
): Uint8Array[] {
  const count = Math.max(1, Math.ceil(payload.length / maxChunk));
  const out: Uint8Array[] = [];
  for (let i = 0; i < count; i++) {
    const part = payload.subarray(i * maxChunk, Math.min(payload.length, (i + 1) * maxChunk));
    const flags = i === count - 1 ? h.flags | FLAG.lastChunk : h.flags & ~FLAG.lastChunk;
    out.push(encodeMessage({ ...h, flags, chunkIndex: i, chunkCount: count }, part));
  }
  return out;
}

// ---------------------------------------------------------------- LZ4 block compressor

const MIN_MATCH = 4;
const LAST_LITERALS = 5;
const MF_LIMIT = 12;
const HASH_LOG = 14;

function read32(b: Uint8Array, i: number): number {
  return ((b[i] ?? 0) | ((b[i + 1] ?? 0) << 8) | ((b[i + 2] ?? 0) << 16) | ((b[i + 3] ?? 0) << 24)) >>> 0;
}

function writeLen(out: number[], n: number): void {
  while (n >= 255) {
    out.push(255);
    n -= 255;
  }
  out.push(n);
}

function emitSequence(
  out: number[],
  src: Uint8Array,
  litStart: number,
  litEnd: number,
  offset: number,
  matchLen: number,
): void {
  const litLen = litEnd - litStart;
  const ml = matchLen - MIN_MATCH;
  out.push(((litLen >= 15 ? 15 : litLen) << 4) | (matchLen === 0 ? 0 : ml >= 15 ? 15 : ml));
  if (litLen >= 15) writeLen(out, litLen - 15);
  for (let i = litStart; i < litEnd; i++) out.push(src[i] ?? 0);
  if (matchLen === 0) return; // last sequence: literals only
  out.push(offset & 0xff, offset >>> 8);
  if (ml >= 15) writeLen(out, ml - 15);
}

/** Greedy LZ4 block compression (valid block format, no size prefix). */
export function lz4CompressBlock(src: Uint8Array): Uint8Array {
  const n = src.length;
  const out: number[] = [];
  if (n < MF_LIMIT + 1) {
    emitSequence(out, src, 0, n, 0, 0);
    return Uint8Array.from(out);
  }
  const table = new Int32Array(1 << HASH_LOG).fill(-1);
  const hash = (v: number): number => (Math.imul(v, 2654435761) >>> (32 - HASH_LOG)) & ((1 << HASH_LOG) - 1);
  const matchLimit = n - LAST_LITERALS;
  let anchor = 0;
  let i = 0;
  while (i < n - MF_LIMIT) {
    const v = read32(src, i);
    const h = hash(v);
    const cand = table[h] ?? -1;
    table[h] = i;
    if (cand >= 0 && i - cand <= 0xffff && read32(src, cand) === v) {
      let len = MIN_MATCH;
      while (i + len < matchLimit && src[cand + len] === src[i + len]) len++;
      emitSequence(out, src, anchor, i, i - cand, len);
      i += len;
      anchor = i;
    } else {
      i++;
    }
  }
  emitSequence(out, src, anchor, n, 0, 0);
  return Uint8Array.from(out);
}

// ---------------------------------------------------------------- payloads

export interface PixelsSub {
  firstPixel: number;
  count: number;
  format: number;
  tap: number;
  decimate: number;
}

export function encodePixelsSubheader(s: PixelsSub): Uint8Array {
  const b = new Uint8Array(12);
  const dv = new DataView(b.buffer);
  dv.setUint32(0, s.firstPixel, true);
  dv.setUint32(4, s.count, true);
  dv.setUint8(8, s.format);
  dv.setUint8(9, s.tap);
  dv.setUint16(10, s.decimate, true);
  return b;
}

export function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export type ValuesEntry = { slot: number; value: number } | { slot: number; vec: [number, number, number, number] };

export function encodeValuesPayload(entries: readonly ValuesEntry[]): Uint8Array {
  const size = 4 + entries.reduce((n, e) => n + ('vec' in e ? 20 : 8), 0);
  const b = new Uint8Array(size);
  const dv = new DataView(b.buffer);
  dv.setUint32(0, entries.length, true);
  let p = 4;
  for (const e of entries) {
    if ('vec' in e) {
      dv.setUint32(p, (e.slot | 0x8000_0000) >>> 0, true);
      e.vec.forEach((x, k) => {
        dv.setFloat32(p + 4 + k * 4, x, true);
      });
      p += 20;
    } else {
      dv.setUint32(p, e.slot, true);
      dv.setFloat32(p + 4, e.value, true);
      p += 8;
    }
  }
  return b;
}

export type Encoding = 'raw' | 'lz4' | 'delta_lz4';

export interface PixelStreamEncoderOptions {
  streamId: number;
  encoding: Encoding;
  /** A keyframe every N frames (the engine: every 2 s, on epoch change, on request). */
  keyframeEvery: number;
  sub: PixelsSub;
  epochLo?: number;
  maxChunk?: number;
  firstSeq?: number;
}

/**
 * Stateful pixel stream encoder: tracks seq (u32 wrap) and the last keyframe
 * for delta frames, exactly like the engine's Preview thread.
 */
export class PixelStreamEncoder {
  seq: number;
  epochLo: number;
  private frames = 0;
  private key: Uint8Array | null = null;
  private forceKey = false;
  private readonly o: PixelStreamEncoderOptions;

  constructor(o: PixelStreamEncoderOptions) {
    this.o = o;
    this.seq = o.firstSeq ?? 0;
    this.epochLo = o.epochLo ?? 1;
  }

  requestKeyframe(): void {
    this.forceKey = true;
  }

  /** Encodes one frame of raw pixel bytes into its message(s). */
  encode(pixels: Uint8Array, frameTimeNs: bigint, opts: { frozen?: boolean } = {}): Uint8Array[] {
    const keyframe =
      this.o.encoding !== 'delta_lz4' || this.key === null || this.forceKey || this.frames % this.o.keyframeEvery === 0;
    this.forceKey = false;
    this.frames++;
    let flags = keyframe ? FLAG.keyframe : 0;
    if (opts.frozen === true) flags |= FLAG.frozen;
    let data = pixels;
    if (!keyframe && this.key !== null) {
      data = new Uint8Array(pixels.length);
      for (let i = 0; i < pixels.length; i++) data[i] = (pixels[i] ?? 0) ^ (this.key[i] ?? 0);
      flags |= FLAG.delta;
    }
    if (keyframe) this.key = pixels.slice();
    if (this.o.encoding !== 'raw') {
      data = lz4CompressBlock(data);
      flags |= FLAG.lz4;
    }
    const payload = concat(encodePixelsSubheader(this.o.sub), data);
    const msgs = encodeChunked(
      { kind: KIND.pixels, flags, streamId: this.o.streamId, seq: this.seq, epochLo: this.epochLo, frameTimeNs },
      payload,
      this.o.maxChunk,
    );
    this.seq = (this.seq + 1) >>> 0;
    return msgs;
  }
}

/** Deterministic xorshift32 PRNG for reproducible test data. */
export function xorshift32(seed: number): () => number {
  let x = seed >>> 0 || 1;
  return () => {
    x ^= x << 13;
    x >>>= 0;
    x ^= x >>> 17;
    x ^= x << 5;
    x >>>= 0;
    return x;
  };
}

/** A moving gradient frame (compressible, changes every frame — like real content). */
export function gradientFrame(count: number, bpp: number, t: number): Uint8Array {
  const b = new Uint8Array(count * bpp);
  for (let i = 0; i < count; i++) {
    for (let c = 0; c < bpp; c++) b[i * bpp + c] = (i + t * (c + 1)) & 0xff;
  }
  return b;
}
