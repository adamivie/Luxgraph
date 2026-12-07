/**
 * LXB1 binary stream framing (01 §10.8, 07 §5.2): header parser and per-stream
 * chunk reassembler.
 *
 * Pure and allocation-free in steady state: the parser writes into a
 * caller-owned header object and reads bytes directly (no `DataView` or
 * `BigInt` per message), and the reassembler reuses its frame object and chunk
 * table. Errors are values, never exceptions (07 §27.3 decoder fuzz).
 *
 * This module is DOM-free (ES2023 only) so it runs in the net worker, the
 * decode worker and node tests alike.
 *
 * Header (little-endian, 32 bytes):
 *
 * | Off | Size | Field              |
 * | --- | ---- | ------------------ |
 * | 0   | 4    | magic `LXB1`       |
 * | 4   | 1    | kind               |
 * | 5   | 1    | flags              |
 * | 6   | 2    | stream_id          |
 * | 8   | 4    | seq (wraps)        |
 * | 12  | 4    | epoch (low 32)     |
 * | 16  | 8    | frame_time_ns      |
 * | 24  | 4    | payload_len        |
 * | 28  | 2    | chunk_index        |
 * | 30  | 2    | chunk_count        |
 */

export const HEADER_LEN = 32;
/** Maximum payload bytes per chunk (01 §10.8: large frames split into ≤ 1 MiB chunks). */
export const MAX_CHUNK_BYTES = 1 << 20;
/** Maximum chunks per frame: 32 MiB max binary message / 1 MiB per chunk (07 §5.2). */
export const MAX_CHUNKS = 64;

/** Stream kinds (01 §10.8). `0x80` (upload chunk) is client → server only and rejected here. */
export const Lxb1Kind = {
  pixels: 1,
  surface: 2,
  nodeTap: 3,
  values: 4,
  meters: 5,
  audio: 6,
  telemetryFrames: 7,
} as const;
export type Lxb1KindCode = (typeof Lxb1Kind)[keyof typeof Lxb1Kind];

/** Wire names of the kinds, as used by `stream.open { kind }`. */
export const LXB1_KIND_NAMES = {
  1: 'pixels',
  2: 'surface',
  3: 'node_tap',
  4: 'values',
  5: 'meters',
  6: 'audio',
  7: 'telemetry_frames',
} as const satisfies Record<Lxb1KindCode, string>;
export type StreamKindName = (typeof LXB1_KIND_NAMES)[Lxb1KindCode];

export function isLxb1Kind(k: number): k is Lxb1KindCode {
  return k >= 1 && k <= 7;
}

/** Header flag bits (01 §10.8). */
export const Lxb1Flag = {
  keyframe: 1 << 0,
  lz4: 1 << 1,
  /** XOR against the last keyframe before lz4. */
  delta: 1 << 2,
  lastChunk: 1 << 3,
  /** Output frozen / blacked out indicator. */
  frozen: 1 << 4,
} as const;

/**
 * A parsed header. `frame_time_ns` is a u64 split into two u32 halves so that
 * parsing never allocates a `BigInt`; use {@link headerFrameTimeNs} when the
 * exact value is needed, or {@link headerFrameTimeMs} for display/interpolation.
 */
export interface Lxb1Header {
  kind: Lxb1KindCode;
  flags: number;
  streamId: number;
  seq: number;
  epochLo: number;
  frameTimeLo: number;
  frameTimeHi: number;
  payloadLen: number;
  chunkIndex: number;
  chunkCount: number;
}

export type Lxb1Error =
  /** Fewer than 32 bytes. */
  | 'short'
  | 'bad_magic'
  /** Kind byte outside 1..7 (includes client-only `0x80`). */
  | 'unknown_kind'
  /** `payload_len` differs from the bytes after the header. */
  | 'length_mismatch'
  /** `chunk_count` is 0 or > 64, or `chunk_index ≥ chunk_count`. */
  | 'bad_chunk'
  /** A chunk payload over 1 MiB. */
  | 'payload_too_large';

export function createHeader(): Lxb1Header {
  return {
    kind: 1,
    flags: 0,
    streamId: 0,
    seq: 0,
    epochLo: 0,
    frameTimeLo: 0,
    frameTimeHi: 0,
    payloadLen: 0,
    chunkIndex: 0,
    chunkCount: 1,
  };
}

const M0 = 0x4c; // 'L'
const M1 = 0x58; // 'X'
const M2 = 0x42; // 'B'
const M3 = 0x31; // '1'

export function readU16(b: Uint8Array, o: number): number {
  return (b[o] ?? 0) | ((b[o + 1] ?? 0) << 8);
}

export function readU32(b: Uint8Array, o: number): number {
  return ((b[o] ?? 0) | ((b[o + 1] ?? 0) << 8) | ((b[o + 2] ?? 0) << 16) | ((b[o + 3] ?? 0) << 24)) >>> 0;
}

const f32Scratch = new Float32Array(1);
const f32ScratchBytes = new Uint8Array(f32Scratch.buffer);

/** Little-endian f32 without allocating a DataView. */
export function readF32(b: Uint8Array, o: number): number {
  f32ScratchBytes[0] = b[o] ?? 0;
  f32ScratchBytes[1] = b[o + 1] ?? 0;
  f32ScratchBytes[2] = b[o + 2] ?? 0;
  f32ScratchBytes[3] = b[o + 3] ?? 0;
  return f32Scratch[0] ?? 0;
}

/**
 * Parses and validates the header of one complete binary WebSocket message
 * (`msg` holds exactly the message, header included) into `out`.
 * Returns `null` on success, else the error; `out` is unspecified on error.
 */
export function parseHeader(msg: Uint8Array, out: Lxb1Header): Lxb1Error | null {
  if (msg.length < HEADER_LEN) return 'short';
  if (msg[0] !== M0 || msg[1] !== M1 || msg[2] !== M2 || msg[3] !== M3) return 'bad_magic';
  const kind = msg[4] ?? 0;
  if (!isLxb1Kind(kind)) return 'unknown_kind';
  const payloadLen = readU32(msg, 24);
  if (payloadLen !== msg.length - HEADER_LEN) return 'length_mismatch';
  const chunkIndex = readU16(msg, 28);
  const chunkCount = readU16(msg, 30);
  if (chunkCount === 0 || chunkCount > MAX_CHUNKS || chunkIndex >= chunkCount) return 'bad_chunk';
  if (payloadLen > MAX_CHUNK_BYTES) return 'payload_too_large';
  out.kind = kind;
  out.flags = msg[5] ?? 0;
  out.streamId = readU16(msg, 6);
  out.seq = readU32(msg, 8);
  out.epochLo = readU32(msg, 12);
  out.frameTimeLo = readU32(msg, 16);
  out.frameTimeHi = readU32(msg, 20);
  out.payloadLen = payloadLen;
  out.chunkIndex = chunkIndex;
  out.chunkCount = chunkCount;
  return null;
}

/** Reads only the stream id of a message that passed {@link parseHeader}. */
export function peekStreamId(msg: Uint8Array): number {
  return readU16(msg, 6);
}

/** Exact engine `MonoNs` of the frame (allocates a BigInt; not for per-frame hot paths). */
export function headerFrameTimeNs(h: Pick<Lxb1Header, 'frameTimeLo' | 'frameTimeHi'>): bigint {
  return (BigInt(h.frameTimeHi) << 32n) | BigInt(h.frameTimeLo);
}

/** Frame time in milliseconds as a float (exact to well below a microsecond for ~100 days of uptime). */
export function headerFrameTimeMs(h: Pick<Lxb1Header, 'frameTimeLo' | 'frameTimeHi'>): number {
  return (h.frameTimeHi * 4294967296 + h.frameTimeLo) / 1e6;
}

/** `(a - b) mod 2³²` as a signed distance in (−2³¹, 2³¹]: > 0 when `a` is after `b`. */
export function seqDistance(a: number, b: number): number {
  return ((a - b) | 0) === -2147483648 ? 2147483648 : (a - b) | 0;
}

/** The successor of `seq` with u32 wrap. */
export function nextSeq(seq: number): number {
  return (seq + 1) >>> 0;
}

/**
 * A complete frame produced by the {@link Reassembler}. The object is reused
 * for every frame of a stream: consume it synchronously (or copy what you need)
 * before the next `push`.
 */
export interface AssembledFrame {
  kind: Lxb1KindCode;
  /** Flags of the first chunk, minus `lastChunk`. */
  flags: number;
  streamId: number;
  seq: number;
  epochLo: number;
  frameTimeLo: number;
  frameTimeHi: number;
  chunkCount: number;
  /** Payload bytes are `bytes[offset, offset + length)`. */
  bytes: Uint8Array;
  offset: number;
  length: number;
}

/** Where multi-chunk frames are assembled: returns a buffer of at least `size` bytes. */
export type FrameAllocator = (size: number) => Uint8Array;

/**
 * Default allocator: a single growable buffer reused for every frame (zero heap
 * growth once the largest frame has been seen). Use a fresh-allocation
 * allocator instead when the assembled bytes are transferred to another thread.
 */
export function reusableAllocator(): FrameAllocator {
  let buf = new Uint8Array(0);
  return (size) => {
    if (buf.length < size) buf = new Uint8Array(Math.max(size, buf.length * 2));
    return buf;
  };
}

/** Fresh buffer per multi-chunk frame (for frames whose buffer is transferred away). */
export const freshAllocator: FrameAllocator = (size) => new Uint8Array(size);

export interface ReassemblerStats {
  /** Frames completed. */
  completed: number;
  /** Partial frames discarded because a chunk of another frame arrived (07 §5.2). */
  discardedPartials: number;
  /** Chunks rejected as inconsistent (duplicate index, changed count/kind/epoch). */
  rejectedChunks: number;
  /** Frames the engine sent that never arrived, from seq gaps (drop-oldest, 01 §10.7). */
  droppedFrames: number;
}

/**
 * Chunk reassembly for ONE stream id (07 §5.2). Keeps at most one frame in
 * assembly; a chunk with a different seq discards the partial frame. Chunks of
 * a frame may arrive in any order. Single-chunk frames are returned without a
 * copy (the frame views the message bytes).
 */
export class Reassembler {
  readonly stats: ReassemblerStats = { completed: 0, discardedPartials: 0, rejectedChunks: 0, droppedFrames: 0 };

  private readonly alloc: FrameAllocator;
  private readonly frame: AssembledFrame = {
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
  /** Message bytes per chunk index of the frame in assembly (references only, never copied until complete). */
  private readonly chunks: (Uint8Array | null)[] = new Array<Uint8Array | null>(MAX_CHUNKS).fill(null);
  private assembling = false;
  private received = 0;
  private partSeq = 0;
  private partCount = 0;
  private partKind: Lxb1KindCode = 1;
  private partEpoch = 0;
  private partFlags = 0;
  private partTimeLo = 0;
  private partTimeHi = 0;
  private hasLast = false;
  private lastSeq = 0;

  constructor(alloc: FrameAllocator = reusableAllocator()) {
    this.alloc = alloc;
  }

  /**
   * Adds one message (`msg` = whole message, `h` = its parsed header). Returns
   * the completed frame, or `null` while chunks are outstanding or when the
   * chunk was rejected.
   */
  push(h: Lxb1Header, msg: Uint8Array): AssembledFrame | null {
    if (h.chunkCount === 1) {
      if (this.assembling) this.discardPartial();
      this.noteSeq(h.seq);
      const f = this.frame;
      f.kind = h.kind;
      f.flags = h.flags & ~Lxb1Flag.lastChunk;
      f.streamId = h.streamId;
      f.seq = h.seq;
      f.epochLo = h.epochLo;
      f.frameTimeLo = h.frameTimeLo;
      f.frameTimeHi = h.frameTimeHi;
      f.chunkCount = 1;
      f.bytes = msg;
      f.offset = HEADER_LEN;
      f.length = h.payloadLen;
      this.stats.completed++;
      return f;
    }

    if (this.assembling && h.seq !== this.partSeq) this.discardPartial();
    if (!this.assembling) {
      this.assembling = true;
      this.received = 0;
      this.partSeq = h.seq;
      this.partCount = h.chunkCount;
      this.partKind = h.kind;
      this.partEpoch = h.epochLo;
      this.partFlags = 0;
      this.partTimeLo = h.frameTimeLo;
      this.partTimeHi = h.frameTimeHi;
    } else if (h.chunkCount !== this.partCount || h.kind !== this.partKind || h.epochLo !== this.partEpoch) {
      // Same seq but a different frame shape: the stream is corrupt; drop both.
      this.stats.rejectedChunks++;
      this.discardPartial();
      return null;
    }
    if (this.chunks[h.chunkIndex] !== null) {
      this.stats.rejectedChunks++;
      this.discardPartial();
      return null;
    }
    this.chunks[h.chunkIndex] = msg;
    this.received++;
    if (h.chunkIndex === 0) this.partFlags = h.flags & ~Lxb1Flag.lastChunk;
    if (this.received < this.partCount) return null;

    // Complete: copy the chunks in index order into one buffer.
    let total = 0;
    for (let i = 0; i < this.partCount; i++) total += (this.chunks[i]?.length ?? HEADER_LEN) - HEADER_LEN;
    const out = this.alloc(total);
    let at = 0;
    for (let i = 0; i < this.partCount; i++) {
      const c = this.chunks[i];
      if (c !== null && c !== undefined) {
        out.set(c.subarray(HEADER_LEN), at);
        at += c.length - HEADER_LEN;
      }
      this.chunks[i] = null;
    }
    this.assembling = false;
    this.noteSeq(this.partSeq);
    const f = this.frame;
    f.kind = this.partKind;
    f.flags = this.partFlags;
    f.streamId = h.streamId;
    f.seq = this.partSeq;
    f.epochLo = this.partEpoch;
    f.frameTimeLo = this.partTimeLo;
    f.frameTimeHi = this.partTimeHi;
    f.chunkCount = this.partCount;
    f.bytes = out;
    f.offset = 0;
    f.length = total;
    this.stats.completed++;
    return f;
  }

  /** Forget the stream position (stream reopened / reconnected). */
  reset(): void {
    if (this.assembling) this.discardPartial();
    this.hasLast = false;
  }

  private discardPartial(): void {
    for (let i = 0; i < MAX_CHUNKS; i++) this.chunks[i] = null;
    this.assembling = false;
    this.received = 0;
    this.stats.discardedPartials++;
  }

  private noteSeq(seq: number): void {
    if (this.hasLast) {
      const d = seqDistance(seq, this.lastSeq);
      if (d > 1) this.stats.droppedFrames += d - 1;
    }
    this.hasLast = true;
    this.lastSeq = seq;
  }
}

/** Pixel formats of the `pixels` payload (01 §10.8). */
export const PixelFormat = { rgb8: 1, rgb565: 2, rgbw8: 3, rgb16f: 4 } as const;
export type PixelFormatCode = (typeof PixelFormat)[keyof typeof PixelFormat];
export type PixelFormatName = keyof typeof PixelFormat;

/** Bytes per pixel by format code; 0 for unknown codes. */
export function bytesPerPixel(format: number): number {
  switch (format) {
    case PixelFormat.rgb8:
      return 3;
    case PixelFormat.rgb565:
      return 2;
    case PixelFormat.rgbw8:
      return 4;
    case PixelFormat.rgb16f:
      return 6;
    default:
      return 0;
  }
}

/** Length of the `pixels` payload sub-header: `u32 first_pixel, u32 count, u8 format, u8 tap, u16 decimate`. */
export const PIXELS_SUBHEADER_LEN = 12;

export interface PixelsSubheader {
  firstPixel: number;
  count: number;
  format: PixelFormatCode;
  tap: number;
  decimate: number;
}

export type PixelsSubheaderError = 'short' | 'bad_format' | 'bad_decimate';

/** Parses the 12-byte `pixels` sub-header at `bytes[offset]` into `out`. */
export function parsePixelsSubheader(
  bytes: Uint8Array,
  offset: number,
  length: number,
  out: PixelsSubheader,
): PixelsSubheaderError | null {
  if (length < PIXELS_SUBHEADER_LEN) return 'short';
  const format = bytes[offset + 8] ?? 0;
  if (bytesPerPixel(format) === 0) return 'bad_format';
  const decimate = readU16(bytes, offset + 10);
  if (decimate === 0) return 'bad_decimate';
  out.firstPixel = readU32(bytes, offset);
  out.count = readU32(bytes, offset + 4);
  out.format = format as PixelFormatCode;
  out.tap = bytes[offset + 9] ?? 0;
  out.decimate = decimate;
  return null;
}
