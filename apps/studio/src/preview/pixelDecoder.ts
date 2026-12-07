/**
 * `pixels` stream decoder (01 §10.8, 07 §5.2/§5.4): raw / lz4 / delta-lz4
 * payloads, keyframe tracking, gap → keyframe request, epoch hold.
 *
 * One decoder per stream id. Buffers (current, keyframe, held) are allocated
 * once and grown only when a larger frame arrives, so a steady stream decodes
 * with zero heap growth (tested over 10 k frames). The result object and its
 * `pixels` view are reused: consume synchronously (GPU upload, copy into a
 * transfer buffer) before the next `decode`.
 *
 * Wire contract decided for M1 (documented in docs/dev/M1b-frontend.md):
 * the 12-byte pixels sub-header is never compressed; for `lz4` frames the rest
 * of the payload is one LZ4 block (`lz4_flex::block::compress`, no size prefix)
 * whose decompressed size must be exactly `count × bytesPerPixel(format)`; for
 * `delta` frames the decompressed bytes are XORed with the last keyframe's
 * pixel bytes, which must have the same `first_pixel`, `count` and `format`.
 * The engine sends a keyframe whenever the epoch changes (01 §10.8): a delta
 * whose epoch differs from its keyframe's is discarded like one after a gap.
 */

import {
  type AssembledFrame,
  bytesPerPixel,
  Lxb1Flag,
  nextSeq,
  parsePixelsSubheader,
  PIXELS_SUBHEADER_LEN,
  type PixelFormatCode,
  type PixelsSubheader,
  type PixelsSubheaderError,
} from './lxb1';
import { lz4DecompressBlock } from './lz4';

export type PixelDecodeStatus =
  /** `pixels` holds the decoded frame. */
  | 'ok'
  /** Decoded, but the frame's epoch differs from the loaded geometry: held (max 1) until it matches. */
  | 'held'
  /** A delta frame arrived without a usable keyframe (start, gap, error): discarded; keyframe requested. */
  | 'waiting_keyframe'
  /** The frame is invalid and was dropped (never partially applied). */
  | 'error';

export type PixelDecodeError =
  | `subheader_${PixelsSubheaderError}`
  | 'not_pixels'
  | 'too_large'
  | 'length_mismatch'
  | 'lz4_truncated'
  | 'lz4_overflow'
  | 'lz4_bad_offset'
  | 'delta_shape_mismatch';

export interface DecodedPixels {
  status: PixelDecodeStatus;
  error: PixelDecodeError | null;
  streamId: number;
  seq: number;
  epochLo: number;
  frameTimeLo: number;
  frameTimeHi: number;
  keyframe: boolean;
  /** Output frozen / blackout indicator (flag bit 4). */
  frozen: boolean;
  firstPixel: number;
  count: number;
  format: PixelFormatCode;
  tap: number;
  decimate: number;
  /** Decoded pixel bytes (`count × bytesPerPixel`), valid only when status is `ok`. */
  pixels: Uint8Array;
}

export interface PixelDecoderStats {
  decoded: number;
  keyframes: number;
  deltas: number;
  /** Delta frames discarded while waiting for a keyframe. */
  discardedDeltas: number;
  errors: number;
  /** Seq discontinuities observed. */
  gaps: number;
  held: number;
  keyframeRequests: number;
}

export interface PixelDecoderOptions {
  /** Largest decoded frame accepted, in bytes (default 64 MiB: 10 M rgb16f pixels would exceed it). */
  readonly maxFrameBytes?: number;
  /**
   * Called when a keyframe is needed (07 §5.2, R3: `stream.update { force_keyframe: true }`),
   * at most once per `keyframeRequestIntervalMs`.
   */
  readonly onKeyframeNeeded?: (streamId: number) => void;
  /** Minimum interval between keyframe requests (default 1000 ms). */
  readonly keyframeRequestIntervalMs?: number;
  /** Monotonic clock in ms (default `performance.now`). */
  readonly now?: () => number;
}

const DEFAULT_MAX_FRAME_BYTES = 64 * 1024 * 1024;

/** A growable byte buffer with 32-bit word access for fast XOR. */
class ByteBuf {
  bytes = new Uint8Array(0);
  words = new Uint32Array(0);
  private view = new Uint8Array(0);

  ensure(size: number): void {
    if (this.bytes.length >= size) return;
    const cap = (Math.max(size, this.bytes.length * 2) + 3) & ~3;
    const buf = new ArrayBuffer(cap);
    this.bytes = new Uint8Array(buf);
    this.words = new Uint32Array(buf);
    this.view = this.bytes.subarray(0, 0);
  }

  /** A view of the first `len` bytes, reused while `len` is unchanged. */
  viewOf(len: number): Uint8Array {
    if (this.view.length !== len || this.view.buffer !== this.bytes.buffer) this.view = this.bytes.subarray(0, len);
    return this.view;
  }
}

export class PixelStreamDecoder {
  readonly stats: PixelDecoderStats = {
    decoded: 0,
    keyframes: 0,
    deltas: 0,
    discardedDeltas: 0,
    errors: 0,
    gaps: 0,
    held: 0,
    keyframeRequests: 0,
  };

  private readonly maxFrameBytes: number;
  private readonly onKeyframeNeeded: ((streamId: number) => void) | undefined;
  private readonly keyframeIntervalMs: number;
  private readonly now: () => number;

  private readonly cur = new ByteBuf();
  private readonly key = new ByteBuf();
  private readonly heldBuf = new ByteBuf();
  private readonly sub: PixelsSubheader = { firstPixel: 0, count: 0, format: 1, tap: 0, decimate: 1 };
  private readonly result: DecodedPixels = {
    status: 'error',
    error: null,
    streamId: 0,
    seq: 0,
    epochLo: 0,
    frameTimeLo: 0,
    frameTimeHi: 0,
    keyframe: false,
    frozen: false,
    firstPixel: 0,
    count: 0,
    format: 1,
    tap: 0,
    decimate: 1,
    pixels: new Uint8Array(0),
  };
  private readonly heldMeta: DecodedPixels = { ...this.result };

  private haveKey = false;
  private keyFirst = 0;
  private keyCount = 0;
  private keyFormat = 0;
  private keyEpoch = 0;
  private keyLen = 0;
  private needKeyframe = false;
  private hasLastSeq = false;
  private lastSeq = 0;
  private lastRequestAt = Number.NEGATIVE_INFINITY;
  private geometryEpoch: number | null = null;
  private hasHeld = false;
  private heldLen = 0;

  constructor(opts: PixelDecoderOptions = {}) {
    this.maxFrameBytes = opts.maxFrameBytes ?? DEFAULT_MAX_FRAME_BYTES;
    this.onKeyframeNeeded = opts.onKeyframeNeeded;
    this.keyframeIntervalMs = opts.keyframeRequestIntervalMs ?? 1000;
    this.now = opts.now ?? (() => performance.now());
  }

  /** True while deltas are being discarded until the next keyframe. */
  get awaitingKeyframe(): boolean {
    return this.needKeyframe || !this.haveKey;
  }

  /**
   * Sets the epoch (low 32 bits) of the loaded pixel geometry (07 §5.3), or
   * `null` to disable the epoch check. Frames of other epochs are held.
   */
  setGeometryEpoch(epochLo: number | null): void {
    this.geometryEpoch = epochLo;
  }

  /** Returns the held frame if its epoch now matches the geometry (then clears it), else `null`. */
  releaseHeld(): DecodedPixels | null {
    if (!this.hasHeld) return null;
    if (this.geometryEpoch !== null && this.heldMeta.epochLo !== this.geometryEpoch) return null;
    this.hasHeld = false;
    const r = this.result;
    Object.assign(r, this.heldMeta);
    r.status = 'ok';
    r.error = null;
    r.pixels = this.heldBuf.viewOf(this.heldLen);
    return r;
  }

  /** Forget stream state (reopen/reconnect): the next delta waits for a keyframe. */
  reset(): void {
    this.haveKey = false;
    this.needKeyframe = false;
    this.hasLastSeq = false;
    this.hasHeld = false;
  }

  decode(frame: AssembledFrame): DecodedPixels {
    const r = this.result;
    r.streamId = frame.streamId;
    r.seq = frame.seq;
    r.epochLo = frame.epochLo;
    r.frameTimeLo = frame.frameTimeLo;
    r.frameTimeHi = frame.frameTimeHi;
    r.keyframe = (frame.flags & Lxb1Flag.keyframe) !== 0;
    r.frozen = (frame.flags & Lxb1Flag.frozen) !== 0;
    r.error = null;

    if (frame.kind !== 1) return this.fail('not_pixels', false);
    const subErr = parsePixelsSubheader(frame.bytes, frame.offset, frame.length, this.sub);
    if (subErr !== null) return this.fail(`subheader_${subErr}`, true);
    const sub = this.sub;
    r.firstPixel = sub.firstPixel;
    r.count = sub.count;
    r.format = sub.format;
    r.tap = sub.tap;
    r.decimate = sub.decimate;

    // Seq continuity: a gap may have swallowed a keyframe, so deltas are unusable until the next one.
    if (this.hasLastSeq && frame.seq !== nextSeq(this.lastSeq)) {
      this.stats.gaps++;
      this.needKeyframe = true;
    }
    this.hasLastSeq = true;
    this.lastSeq = frame.seq;

    const isDelta = (frame.flags & Lxb1Flag.delta) !== 0;
    const isLz4 = (frame.flags & Lxb1Flag.lz4) !== 0;
    const expected = sub.count * bytesPerPixel(sub.format);
    if (expected > this.maxFrameBytes) return this.fail('too_large', true);

    if (isDelta) {
      // A new epoch restarts the delta chain with a keyframe; never XOR across epochs.
      if (this.haveKey && frame.epochLo !== this.keyEpoch) this.needKeyframe = true;
      if (!this.haveKey || this.needKeyframe) {
        this.stats.discardedDeltas++;
        this.requestKeyframe(frame.streamId);
        r.status = 'waiting_keyframe';
        return r;
      }
      if (sub.firstPixel !== this.keyFirst || sub.count !== this.keyCount || sub.format !== this.keyFormat) {
        return this.fail('delta_shape_mismatch', true);
      }
    }

    this.cur.ensure(expected);
    const src = frame.bytes;
    const start = frame.offset + PIXELS_SUBHEADER_LEN;
    const end = frame.offset + frame.length;
    if (isLz4) {
      const n = lz4DecompressBlock(src, start, end, this.cur.bytes, 0, expected);
      if (n === -1) return this.fail('lz4_truncated', true);
      if (n === -2) return this.fail('lz4_overflow', true);
      if (n === -3) return this.fail('lz4_bad_offset', true);
      if (n !== expected) return this.fail('length_mismatch', true);
    } else {
      if (end - start !== expected) return this.fail('length_mismatch', true);
      this.cur.bytes.set(src.subarray(start, end), 0);
    }

    if (isDelta) {
      this.xorWithKey(expected);
      this.stats.deltas++;
    }
    if (r.keyframe) {
      this.key.ensure(expected);
      this.key.bytes.set(this.cur.viewOf(expected), 0);
      this.haveKey = true;
      this.needKeyframe = false;
      this.keyFirst = sub.firstPixel;
      this.keyCount = sub.count;
      this.keyFormat = sub.format;
      this.keyEpoch = frame.epochLo;
      this.keyLen = expected;
      this.stats.keyframes++;
    }
    this.stats.decoded++;

    if (this.geometryEpoch !== null && frame.epochLo !== this.geometryEpoch) {
      this.heldBuf.ensure(expected);
      this.heldBuf.bytes.set(this.cur.viewOf(expected), 0);
      this.heldLen = expected;
      Object.assign(this.heldMeta, r);
      this.hasHeld = true;
      this.stats.held++;
      r.status = 'held';
      return r;
    }
    this.hasHeld = false;
    r.status = 'ok';
    r.pixels = this.cur.viewOf(expected);
    return r;
  }

  private xorWithKey(len: number): void {
    if (len > this.keyLen) return; // guarded by the shape check; defensive
    const words = len >>> 2;
    const cw = this.cur.words;
    const kw = this.key.words;
    for (let i = 0; i < words; i++) cw[i] = ((cw[i] ?? 0) ^ (kw[i] ?? 0)) >>> 0;
    const cb = this.cur.bytes;
    const kb = this.key.bytes;
    for (let i = words << 2; i < len; i++) cb[i] = (cb[i] ?? 0) ^ (kb[i] ?? 0);
  }

  private fail(error: PixelDecodeError, invalidatesReference: boolean): DecodedPixels {
    this.stats.errors++;
    if (invalidatesReference) {
      // A broken frame may have been a keyframe the engine now deltas against.
      this.needKeyframe = true;
      this.requestKeyframe(this.result.streamId);
    }
    const r = this.result;
    r.status = 'error';
    r.error = error;
    return r;
  }

  private requestKeyframe(streamId: number): void {
    if (this.onKeyframeNeeded === undefined) return;
    const t = this.now();
    if (t - this.lastRequestAt < this.keyframeIntervalMs) return;
    this.lastRequestAt = t;
    this.stats.keyframeRequests++;
    this.onKeyframeNeeded(streamId);
  }
}
