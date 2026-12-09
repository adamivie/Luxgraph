/**
 * Decode-worker logic (07 §3.3, §5.4), independent of the worker global so it
 * is unit-testable. Receives reassembled frames from the net worker over a
 * `MessagePort`, decodes `pixels` frames (lz4 / delta-XOR) with one
 * {@link PixelStreamDecoder} per stream, and transfers the decoded bytes to the
 * consumer (main thread today; the viewport worker in wave C).
 *
 * Decoded bytes travel in pooled transfer buffers (07 §5.4: "3 per stream"):
 * the consumer posts each buffer back with `release` after uploading it. When
 * the pool is exhausted (consumer slower than the stream) the newest decoded
 * frame is dropped, never queued — the decoder state still advances, so the
 * next delivered frame is correct.
 *
 * `surface` / `node_tap` frames (JPEG/WebP thumbnails) are forwarded unchanged
 * for image decoding by their consumer.
 */

import { type AssembledFrame } from './lxb1';
import { type PixelDecodeError, PixelStreamDecoder } from './pixelDecoder';
import {
  createThumbScratch,
  rasterThumb,
  resetThumbView,
  type ThumbGeometry,
  thumbZoom,
  type ThumbScratch,
} from './thumbRaster';

/** A reassembled LXB1 frame as posted by the net worker (the buffer is transferred). */
export interface EncodedFrameMsg {
  readonly t: 'frame';
  readonly kind: number;
  readonly flags: number;
  readonly streamId: number;
  readonly seq: number;
  readonly epochLo: number;
  readonly frameTimeLo: number;
  readonly frameTimeHi: number;
  readonly buffer: ArrayBuffer;
  readonly offset: number;
  readonly length: number;
}

export type DecoderInMsg =
  | EncodedFrameMsg
  /** Return a pixel buffer to the stream's pool. */
  | { readonly t: 'release'; readonly streamId: number; readonly buffer: ArrayBuffer }
  /** Epoch (low 32 bits) of the loaded pixel geometry for a stream, or null to accept every epoch. */
  | { readonly t: 'geometry_epoch'; readonly streamId: number; readonly epochLo: number | null }
  /** The stream was (re)opened: forget its keyframe and seq. */
  | { readonly t: 'reset_stream'; readonly streamId: number }
  /** The stream was closed: free its decoder and pool. */
  | { readonly t: 'close_stream'; readonly streamId: number }
  /**
   * A consumer of the stream went away without returning its buffers (a viewport worker
   * that was terminated holds them for good): forget them, so the pool can allocate again.
   * The decoder state is kept, so the stream carries on with its next frame.
   */
  | { readonly t: 'reclaim'; readonly streamId: number }
  /**
   * Front-view layout for clip thumbnails (07 §12.3, `thumbGeometry`) of one geometry
   * version (`key`), and the image size. `uv` is transferred; replaces an older layout
   * with the same key.
   */
  | {
      readonly t: 'thumb_geometry';
      readonly key: string;
      readonly width: number;
      readonly height: number;
      readonly uv: Float32Array;
      readonly extentU: number;
      readonly extentV: number;
      readonly spacing: number;
    }
  /** Rasterize a stream's frames into thumbnails with the layout of `key` (null: deliver pixels again). */
  | { readonly t: 'thumb_stream'; readonly streamId: number; readonly key: string | null };

export interface DecodedFrameMsg {
  readonly t: 'pixels';
  readonly streamId: number;
  readonly seq: number;
  readonly epochLo: number;
  readonly frameTimeLo: number;
  readonly frameTimeHi: number;
  readonly keyframe: boolean;
  readonly frozen: boolean;
  readonly firstPixel: number;
  readonly count: number;
  readonly format: number;
  readonly tap: number;
  readonly decimate: number;
  /** Decode time of this frame (07 §27.8 telemetry; the perf harness reports it). */
  readonly decodeMs: number;
  /**
   * When this frame's decode began, as `performance.timeOrigin + performance.now()` ms (comparable
   * across workers): the GPU perf spec measures decode → draw from it.
   */
  readonly decodeStartedAt: number;
  /** Pixel bytes are `new Uint8Array(buffer, 0, length)`; post the buffer back with `release`. */
  readonly buffer: ArrayBuffer;
  readonly length: number;
}

/** A rasterized clip thumbnail (RGBA8 `width × height`); post the buffer back with `release`. */
export interface ThumbFrameMsg {
  readonly t: 'thumb';
  readonly streamId: number;
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly frozen: boolean;
  /** Pixels that landed on the image. */
  readonly landed: number;
  /**
   * Lit pixels of this frame (any channel above `LIT_THRESHOLD`): 0 for a dark frame, such as
   * the off phase of a strobe. Lets the Studio keep a lit frame for the clip's poster.
   */
  readonly lit: number;
  /** How much of the stage the image frames (1: all of it; smaller: zoomed to the lit pixels). */
  readonly zoom: number;
  /** Decode + raster time of this frame (07 §27.8 telemetry). */
  readonly decodeMs: number;
  readonly buffer: ArrayBuffer;
  readonly length: number;
}

export type DecoderOutMsg =
  | DecodedFrameMsg
  | ThumbFrameMsg
  | EncodedFrameMsg
  /** Ask the engine for a keyframe (`stream.update { force_keyframe: true }`, 07 §5.2), already rate-limited. */
  | { readonly t: 'keyframe_needed'; readonly streamId: number }
  | { readonly t: 'decode_error'; readonly streamId: number; readonly error: PixelDecodeError };

export interface DecodeHostOptions {
  readonly post: (msg: DecoderOutMsg, transfer: Transferable[]) => void;
  /** Transfer buffers per stream (default 3). */
  readonly poolSize?: number;
  readonly now?: () => number;
}

export interface DecodeHostStreamStats {
  readonly streamId: number;
  readonly delivered: number;
  /** Decoded frames dropped because every pool buffer was still with the consumer. */
  readonly poolStarved: number;
}

export interface DecodeHost {
  handle(msg: DecoderInMsg): void;
  stats(): DecodeHostStreamStats[];
}

interface ThumbLayout {
  readonly width: number;
  readonly height: number;
  readonly geom: ThumbGeometry;
}

interface StreamState {
  /** Thumbnail layout key, or null for raw pixel delivery. */
  thumbKey: string | null;
  thumbScratch: ThumbScratch | null;
  readonly decoder: PixelStreamDecoder;
  readonly free: ArrayBuffer[];
  allocated: number;
  delivered: number;
  poolStarved: number;
  /**
   * The latest of the stream's first {@link EARLY_FRAMES} decoded frames, kept (copied) until
   * the stream is registered as a thumbnail stream. A stream's frames come straight from the
   * net worker while its `thumb_stream` registration goes through the main thread after the
   * `stream.open` reply, so the first frames can arrive before it: the registration (or the
   * layout, if it comes later) draws this frame instead of losing it. It also survives the
   * `reset_stream` that the same reply triggers.
   */
  early: DecodedFrame | null;
  /** Frames decoded so far (bounded: only counts up to {@link EARLY_FRAMES}). */
  decodedEarly: number;
}

type DecodedFrame = ReturnType<PixelStreamDecoder['decode']>;

/** How many of a stream's first frames are kept for a late thumbnail registration. */
const EARLY_FRAMES = 4;

export function createDecodeHost(opts: DecodeHostOptions): DecodeHost {
  const poolSize = opts.poolSize ?? 3;
  const now = opts.now ?? (() => performance.now());
  const streams = new Map<number, StreamState>();
  const thumbLayouts = new Map<string, ThumbLayout>();
  const frame: AssembledFrame = {
    kind: 1,
    flags: 0,
    streamId: 0,
    seq: 0,
    epochLo: 0,
    frameTimeLo: 0,
    frameTimeHi: 0,
    chunkCount: 1,
    bytes: new Uint8Array(0),
    offset: 0,
    length: 0,
  };

  const stream = (streamId: number): StreamState => {
    let s = streams.get(streamId);
    if (s === undefined) {
      const decoderOpts = {
        onKeyframeNeeded: (id: number) => {
          opts.post({ t: 'keyframe_needed', streamId: id }, []);
        },
        ...(opts.now === undefined ? {} : { now: opts.now }),
      };
      s = {
        thumbKey: null,
        thumbScratch: null,
        decoder: new PixelStreamDecoder(decoderOpts),
        free: [],
        allocated: 0,
        delivered: 0,
        poolStarved: 0,
        early: null,
        decodedEarly: 0,
      };
      streams.set(streamId, s);
    }
    return s;
  };

  const acquire = (s: StreamState, size: number): ArrayBuffer | null => {
    for (let i = 0; i < s.free.length; i++) {
      const b = s.free[i];
      if (b !== undefined && b.byteLength >= size) {
        s.free.splice(i, 1);
        return b;
      }
    }
    if (s.allocated < poolSize) {
      s.allocated++;
      return new ArrayBuffer(size);
    }
    if (s.free.length > 0) {
      // Every pooled buffer is too small (the frame grew): replace one.
      s.free.pop();
      return new ArrayBuffer(size);
    }
    return null;
  };

  const deliverThumb = (
    s: StreamState,
    r: ReturnType<PixelStreamDecoder['decode']>,
    t: ThumbLayout,
    startedAt: number,
  ): void => {
    const size = t.width * t.height * 4;
    const buffer = acquire(s, size);
    if (buffer === null) {
      s.poolStarved++;
      return;
    }
    if (s.thumbScratch?.accum.length !== t.width * t.height * 3) s.thumbScratch = createThumbScratch(t.width, t.height);
    const landed = rasterThumb(
      r.pixels,
      r.format,
      r.firstPixel,
      r.count,
      r.decimate,
      t.geom,
      t.width,
      t.height,
      new Uint8Array(buffer, 0, size),
      s.thumbScratch,
      startedAt,
    );
    s.delivered++;
    opts.post(
      {
        t: 'thumb',
        streamId: r.streamId,
        seq: r.seq,
        width: t.width,
        height: t.height,
        frozen: r.frozen,
        landed,
        lit: s.thumbScratch.view.lastLit,
        zoom: thumbZoom(s.thumbScratch.view, t.geom),
        decodeMs: now() - startedAt,
        buffer,
        length: size,
      },
      [buffer],
    );
  };

  /** Keeps a copy of one of the stream's first frames while it is not a thumbnail stream yet. */
  const keepEarly = (s: StreamState, r: DecodedFrame): void => {
    if (s.thumbKey !== null || s.decodedEarly >= EARLY_FRAMES) {
      s.early = null;
      return;
    }
    s.decodedEarly += 1;
    s.early = { ...r, pixels: r.pixels.slice() };
  };

  /** Draws the kept early frame once the stream is a thumbnail stream with its layout. */
  const flushEarly = (s: StreamState): void => {
    if (s.early === null || s.thumbKey === null) return;
    const t = thumbLayouts.get(s.thumbKey);
    if (t === undefined) return;
    const r = s.early;
    s.early = null;
    deliverThumb(s, r, t, now());
  };

  const deliver = (s: StreamState, r: ReturnType<PixelStreamDecoder['decode']>, startedAt = now()): void => {
    const t = s.thumbKey === null ? undefined : thumbLayouts.get(s.thumbKey);
    if (s.thumbKey !== null) {
      // A thumbnail stream without its layout yet draws nothing (the layout follows the geometry).
      if (t !== undefined) deliverThumb(s, r, t, startedAt);
      return;
    }
    const buffer = acquire(s, r.pixels.length);
    if (buffer === null) {
      s.poolStarved++;
      return;
    }
    new Uint8Array(buffer, 0, r.pixels.length).set(r.pixels);
    s.delivered++;
    opts.post(
      {
        t: 'pixels',
        streamId: r.streamId,
        seq: r.seq,
        epochLo: r.epochLo,
        frameTimeLo: r.frameTimeLo,
        frameTimeHi: r.frameTimeHi,
        keyframe: r.keyframe,
        frozen: r.frozen,
        firstPixel: r.firstPixel,
        count: r.count,
        format: r.format,
        tap: r.tap,
        decimate: r.decimate,
        decodeMs: now() - startedAt,
        decodeStartedAt: performance.timeOrigin + startedAt,
        buffer,
        length: r.pixels.length,
      },
      [buffer],
    );
  };

  return {
    handle(msg) {
      switch (msg.t) {
        case 'frame': {
          if (msg.kind !== 1) {
            opts.post(msg, [msg.buffer]);
            return;
          }
          const s = stream(msg.streamId);
          frame.kind = 1;
          frame.flags = msg.flags;
          frame.streamId = msg.streamId;
          frame.seq = msg.seq;
          frame.epochLo = msg.epochLo;
          frame.frameTimeLo = msg.frameTimeLo;
          frame.frameTimeHi = msg.frameTimeHi;
          frame.bytes = new Uint8Array(msg.buffer);
          frame.offset = msg.offset;
          frame.length = msg.length;
          const startedAt = now();
          const r = s.decoder.decode(frame);
          switch (r.status) {
            case 'ok':
              keepEarly(s, r);
              deliver(s, r, startedAt);
              return;
            case 'error':
              if (r.error !== null) opts.post({ t: 'decode_error', streamId: msg.streamId, error: r.error }, []);
              return;
            case 'held':
            case 'waiting_keyframe':
              return;
          }
          return;
        }
        case 'release': {
          const s = streams.get(msg.streamId);
          if (s !== undefined && s.free.length < s.allocated) s.free.push(msg.buffer);
          return;
        }
        case 'geometry_epoch': {
          const s = stream(msg.streamId);
          s.decoder.setGeometryEpoch(msg.epochLo);
          const held = s.decoder.releaseHeld();
          if (held !== null) deliver(s, held);
          return;
        }
        case 'reset_stream': {
          const s = streams.get(msg.streamId);
          // The early frame survives: `reset_stream` is posted when the stream's id becomes
          // known (`stream.open` replied), which is after its first frames may have arrived.
          s?.decoder.reset();
          if (s !== undefined && s.thumbScratch !== null) resetThumbView(s.thumbScratch.view);
          return;
        }
        case 'close_stream':
          streams.delete(msg.streamId);
          return;
        case 'reclaim': {
          const s = streams.get(msg.streamId);
          if (s !== undefined) s.allocated = s.free.length;
          return;
        }
        case 'thumb_geometry':
          thumbLayouts.set(msg.key, {
            width: msg.width,
            height: msg.height,
            geom: { uv: msg.uv, extentU: msg.extentU, extentV: msg.extentV, spacing: msg.spacing },
          });
          // Older geometry versions are no longer referenced by any stream: drop them.
          for (const k of [...thumbLayouts.keys()]) {
            if (k !== msg.key && ![...streams.values()].some((st) => st.thumbKey === k)) thumbLayouts.delete(k);
          }
          for (const st of streams.values()) if (st.thumbKey === msg.key) flushEarly(st);
          return;
        case 'thumb_stream': {
          const s = stream(msg.streamId);
          if (s.thumbKey !== msg.key) {
            // Buffers change size between raw pixels and thumbnails: start the pool afresh.
            s.thumbKey = msg.key;
            s.free.length = 0;
            s.allocated = 0;
            if (s.thumbScratch !== null) resetThumbView(s.thumbScratch.view);
          }
          flushEarly(s);
          return;
        }
      }
    },
    stats() {
      return [...streams].map(([streamId, s]) => ({
        streamId,
        delivered: s.delivered,
        poolStarved: s.poolStarved,
      }));
    },
  };
}
