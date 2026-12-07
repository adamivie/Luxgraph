import { describe, expect, it } from 'vitest';

import { encodeChunked, encodeMessage, FLAG, KIND } from '../../tests/mock-engine/lxb1Encoder';
import {
  createHeader,
  headerFrameTimeMs,
  headerFrameTimeNs,
  HEADER_LEN,
  Lxb1Flag,
  type Lxb1Header,
  MAX_CHUNK_BYTES,
  nextSeq,
  parseHeader,
  parsePixelsSubheader,
  type PixelsSubheader,
  Reassembler,
  reusableAllocator,
  seqDistance,
} from './lxb1';

/** Golden header bytes from `lux-api::stream` (`golden_header_bytes`, crates/lux-api/src/stream.rs). */
const RUST_GOLDEN_HEADER = Uint8Array.from([
  0x4c, 0x58, 0x42, 0x31, 0x01, 0x0b, 0x03, 0x02, 0x07, 0x06, 0x05, 0x04, 0x0b, 0x0a, 0x09, 0x08, 0x17, 0x16, 0x15,
  0x14, 0x13, 0x12, 0x11, 0x10, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
]);

function parse(msg: Uint8Array): Lxb1Header | string {
  const h = createHeader();
  return parseHeader(msg, h) ?? h;
}

function msg(
  over: Partial<{
    kind: number;
    flags: number;
    streamId: number;
    seq: number;
    epochLo: number;
    t: bigint;
    ci: number;
    cc: number;
  }>,
  payload = new Uint8Array(3),
) {
  return encodeMessage(
    {
      kind: over.kind ?? KIND.pixels,
      flags: over.flags ?? 0,
      streamId: over.streamId ?? 1,
      seq: over.seq ?? 0,
      epochLo: over.epochLo ?? 0,
      frameTimeNs: over.t ?? 0n,
      chunkIndex: over.ci ?? 0,
      chunkCount: over.cc ?? 1,
    },
    payload,
  );
}

describe('LXB1 header', () => {
  it('parses the Rust golden header bytes exactly', () => {
    const m = new Uint8Array(35);
    m.set(RUST_GOLDEN_HEADER);
    m.set([9, 9, 9], 32);
    const h = parse(m);
    expect(h).toEqual({
      kind: 1,
      flags: Lxb1Flag.keyframe | Lxb1Flag.lz4 | Lxb1Flag.lastChunk,
      streamId: 0x0203,
      seq: 0x04050607,
      epochLo: 0x08090a0b,
      frameTimeLo: 0x14151617,
      frameTimeHi: 0x10111213,
      payloadLen: 3,
      chunkIndex: 0,
      chunkCount: 1,
    });
    expect(headerFrameTimeNs(h as Lxb1Header)).toBe(0x1011121314151617n);
  });

  it('the test encoder produces the Rust golden bytes', () => {
    const m = encodeMessage(
      {
        kind: 1,
        flags: FLAG.keyframe | FLAG.lz4 | FLAG.lastChunk,
        streamId: 0x0203,
        seq: 0x04050607,
        epochLo: 0x08090a0b,
        frameTimeNs: 0x1011121314151617n,
        chunkIndex: 0,
        chunkCount: 1,
      },
      new Uint8Array([9, 9, 9]),
    );
    expect([...m.subarray(0, 32)]).toEqual([...RUST_GOLDEN_HEADER]);
  });

  it.each([1, 2, 3, 4, 5, 6, 7])('accepts kind %i', (kind) => {
    expect(parse(msg({ kind }))).toMatchObject({ kind });
  });

  it.each([0, 8, 0x7f, 0x80, 0xff])('rejects kind %i (0x80 upload chunks are client → server only)', (kind) => {
    expect(parse(msg({ kind }))).toBe('unknown_kind');
  });

  it('rejects bad magic', () => {
    const m = msg({});
    m[3] = 0x32; // 'LXB2'
    expect(parse(m)).toBe('bad_magic');
  });

  it('rejects truncated headers', () => {
    expect(parse(new Uint8Array(0))).toBe('short');
    expect(parse(msg({}).subarray(0, 31))).toBe('short');
  });

  it('rejects payload_len that does not match the message', () => {
    const m = msg({}, new Uint8Array(10));
    expect(parse(m.subarray(0, 40))).toBe('length_mismatch');
    const longer = new Uint8Array(m.length + 1);
    longer.set(m);
    expect(parse(longer)).toBe('length_mismatch');
  });

  it('rejects chunk_count 0 and 65 and chunk_index ≥ chunk_count', () => {
    expect(parse(msg({ cc: 0 }))).toBe('bad_chunk');
    expect(parse(msg({ cc: 65 }))).toBe('bad_chunk');
    expect(parse(msg({ cc: 64, ci: 63 }))).toMatchObject({ chunkCount: 64, chunkIndex: 63 });
    expect(parse(msg({ cc: 2, ci: 2 }))).toBe('bad_chunk');
  });

  it('rejects chunk payloads over 1 MiB', () => {
    expect(parse(msg({}, new Uint8Array(MAX_CHUNK_BYTES)))).toMatchObject({ payloadLen: MAX_CHUNK_BYTES });
    expect(parse(msg({}, new Uint8Array(MAX_CHUNK_BYTES + 1)))).toBe('payload_too_large');
  });

  it('reads u32 seq/epoch above 2³¹ unsigned and frame time > 2³²', () => {
    const h = parse(msg({ seq: 0xffffffff, epochLo: 0x80000000, t: 5_000_000_000_123n }));
    expect(h).toMatchObject({ seq: 0xffffffff, epochLo: 0x80000000 });
    expect(headerFrameTimeNs(h as Lxb1Header)).toBe(5_000_000_000_123n);
    expect(headerFrameTimeMs(h as Lxb1Header)).toBeCloseTo(5_000_000.000123, 6);
  });
});

describe('seq arithmetic', () => {
  it('wraps at 2³²', () => {
    expect(nextSeq(0xffffffff)).toBe(0);
    expect(seqDistance(0, 0xffffffff)).toBe(1);
    expect(seqDistance(5, 0xfffffffe)).toBe(7);
    expect(seqDistance(0xfffffffe, 5)).toBe(-7);
    expect(seqDistance(10, 10)).toBe(0);
  });
});

describe('Reassembler', () => {
  const push = (r: Reassembler, m: Uint8Array) => {
    const h = createHeader();
    expect(parseHeader(m, h)).toBeNull();
    return r.push(h, m);
  };
  const payload = (n: number, seed: number) => Uint8Array.from({ length: n }, (_, i) => (i * 7 + seed) & 0xff);

  it('returns single-chunk frames without copying', () => {
    const r = new Reassembler();
    const m = msg({ seq: 4, flags: FLAG.keyframe | FLAG.lastChunk }, payload(10, 1));
    const f = push(r, m);
    expect(f).not.toBeNull();
    expect(f?.bytes).toBe(m);
    expect(f?.offset).toBe(HEADER_LEN);
    expect(f?.length).toBe(10);
    expect(f?.flags).toBe(FLAG.keyframe);
  });

  it('reassembles chunks in order', () => {
    const r = new Reassembler();
    const data = payload(2500, 3);
    const msgs = encodeChunked(
      { kind: 1, flags: FLAG.lz4, streamId: 9, seq: 77, epochLo: 5, frameTimeNs: 42n },
      data,
      1000,
    );
    expect(msgs).toHaveLength(3);
    expect(push(r, msgs[0] ?? new Uint8Array())).toBeNull();
    expect(push(r, msgs[1] ?? new Uint8Array())).toBeNull();
    const f = push(r, msgs[2] ?? new Uint8Array());
    expect(f?.seq).toBe(77);
    expect(f?.epochLo).toBe(5);
    expect(f?.chunkCount).toBe(3);
    expect(f?.flags).toBe(FLAG.lz4);
    expect([...(f?.bytes.subarray(f.offset, f.offset + f.length) ?? [])]).toEqual([...data]);
  });

  it('reassembles out-of-order chunks', () => {
    const r = new Reassembler();
    const data = payload(3001, 5);
    const msgs = encodeChunked({ kind: 1, flags: 0, streamId: 1, seq: 1, epochLo: 0, frameTimeNs: 0n }, data, 1000);
    const order = [3, 0, 2, 1];
    let f = null;
    for (const i of order) f = push(r, msgs[i] ?? new Uint8Array());
    expect([...(f?.bytes.subarray(f.offset, f.offset + f.length) ?? [])]).toEqual([...data]);
  });

  it('a chunk of another seq discards the partial frame (counted)', () => {
    const r = new Reassembler();
    const a = encodeChunked(
      { kind: 1, flags: 0, streamId: 1, seq: 10, epochLo: 0, frameTimeNs: 0n },
      payload(2000, 1),
      1000,
    );
    const b = encodeChunked(
      { kind: 1, flags: 0, streamId: 1, seq: 11, epochLo: 0, frameTimeNs: 0n },
      payload(2000, 2),
      1000,
    );
    expect(push(r, a[0] ?? new Uint8Array())).toBeNull();
    expect(push(r, b[0] ?? new Uint8Array())).toBeNull();
    expect(r.stats.discardedPartials).toBe(1);
    // The late second half of the discarded frame starts a new (doomed) partial…
    expect(push(r, a[1] ?? new Uint8Array())).toBeNull();
    // …and b still completes once its chunks arrive.
    expect(push(r, b[0] ?? new Uint8Array())).toBeNull();
    const f = push(r, b[1] ?? new Uint8Array());
    expect(f?.seq).toBe(11);
  });

  it('a single-chunk frame interrupting a partial discards it', () => {
    const r = new Reassembler();
    const a = encodeChunked(
      { kind: 1, flags: 0, streamId: 1, seq: 1, epochLo: 0, frameTimeNs: 0n },
      payload(2000, 1),
      1000,
    );
    push(r, a[0] ?? new Uint8Array());
    expect(push(r, msg({ seq: 2 }))?.seq).toBe(2);
    expect(r.stats.discardedPartials).toBe(1);
  });

  it('rejects duplicate chunks and inconsistent chunk counts', () => {
    const r = new Reassembler();
    const a = encodeChunked(
      { kind: 1, flags: 0, streamId: 1, seq: 1, epochLo: 0, frameTimeNs: 0n },
      payload(3000, 1),
      1000,
    );
    push(r, a[0] ?? new Uint8Array());
    expect(push(r, a[0] ?? new Uint8Array())).toBeNull();
    expect(r.stats.rejectedChunks).toBe(1);
    const r2 = new Reassembler();
    push(r2, a[0] ?? new Uint8Array());
    expect(push(r2, msg({ seq: 1, ci: 1, cc: 5 }))).toBeNull();
    expect(r2.stats.rejectedChunks).toBe(1);
  });

  it('counts frames lost to seq gaps, across the 2³² wrap', () => {
    const r = new Reassembler();
    push(r, msg({ seq: 0xfffffffd }));
    push(r, msg({ seq: 0xfffffffe }));
    push(r, msg({ seq: 1 })); // skipped 0xffffffff and 0
    expect(r.stats.droppedFrames).toBe(2);
    expect(r.stats.completed).toBe(3);
    r.reset();
    push(r, msg({ seq: 100 }));
    expect(r.stats.droppedFrames).toBe(2);
  });

  it('reuses its buffer for multi-chunk frames with the reusable allocator', () => {
    const r = new Reassembler(reusableAllocator());
    const mk = (seq: number) =>
      encodeChunked({ kind: 1, flags: 0, streamId: 1, seq, epochLo: 0, frameTimeNs: 0n }, payload(2048, seq), 1024);
    let first: Uint8Array | null = null;
    for (let s = 0; s < 5; s++) {
      const [c0, c1] = mk(s);
      push(r, c0 ?? new Uint8Array());
      const f = push(r, c1 ?? new Uint8Array());
      first ??= f?.bytes ?? null;
      expect(f?.bytes).toBe(first);
    }
  });
});

describe('pixels sub-header', () => {
  it('parses and validates', () => {
    const b = new Uint8Array(16);
    const dv = new DataView(b.buffer);
    dv.setUint32(2, 1000, true);
    dv.setUint32(6, 4096, true);
    dv.setUint8(10, 3);
    dv.setUint8(11, 2);
    dv.setUint16(12, 4, true);
    const out: PixelsSubheader = { firstPixel: 0, count: 0, format: 1, tap: 0, decimate: 1 };
    expect(parsePixelsSubheader(b, 2, 14, out)).toBeNull();
    expect(out).toEqual({ firstPixel: 1000, count: 4096, format: 3, tap: 2, decimate: 4 });
    expect(parsePixelsSubheader(b, 2, 11, out)).toBe('short');
    dv.setUint8(10, 9);
    expect(parsePixelsSubheader(b, 2, 14, out)).toBe('bad_format');
    dv.setUint8(10, 1);
    dv.setUint16(12, 0, true);
    expect(parsePixelsSubheader(b, 2, 14, out)).toBe('bad_decimate');
  });
});
