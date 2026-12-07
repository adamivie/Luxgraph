import { describe, expect, it, vi } from 'vitest';

import {
  concat,
  encodeChunked,
  encodePixelsSubheader,
  FLAG,
  FORMAT,
  gradientFrame,
  KIND,
  lz4CompressBlock,
  PixelStreamEncoder,
  type Encoding,
  type PixelsSub,
} from '../../tests/mock-engine/lxb1Encoder';
import { createHeader, parseHeader, Reassembler } from './lxb1';
import { PixelStreamDecoder } from './pixelDecoder';

const SUB: PixelsSub = { firstPixel: 0, count: 500, format: FORMAT.rgb8, tap: 0, decimate: 1 };

function feed(dec: PixelStreamDecoder, r: Reassembler, msgs: Uint8Array[]) {
  let out = null;
  for (const m of msgs) {
    const h = createHeader();
    expect(parseHeader(m, h)).toBeNull();
    const f = r.push(h, m);
    if (f !== null) out = dec.decode(f);
  }
  return out;
}

describe.each<Encoding>(['raw', 'lz4', 'delta_lz4'])('PixelStreamDecoder (%s)', (encoding) => {
  it('keyframe then 10 deltas decode to the raw frames', () => {
    const enc = new PixelStreamEncoder({ streamId: 3, encoding, keyframeEvery: 11, sub: SUB });
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    for (let t = 0; t < 11; t++) {
      const raw = gradientFrame(SUB.count, 3, t);
      const res = feed(dec, r, enc.encode(raw, BigInt(t) * 33_000_000n));
      expect(res?.status).toBe('ok');
      expect(res?.keyframe).toBe(encoding !== 'delta_lz4' || t === 0);
      expect(res?.pixels).toEqual(raw);
      expect(res?.count).toBe(SUB.count);
    }
    expect(dec.stats.errors).toBe(0);
    if (encoding === 'delta_lz4') expect(dec.stats.deltas).toBe(10);
  });

  it('decodes frames split into chunks', () => {
    const big = { ...SUB, count: 3000 };
    const enc = new PixelStreamEncoder({ streamId: 1, encoding, keyframeEvery: 4, sub: big, maxChunk: 1500 });
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    for (let t = 0; t < 6; t++) {
      const raw = gradientFrame(big.count, 3, t * 5);
      const msgs = enc.encode(raw, 0n);
      if (encoding === 'raw') expect(msgs.length).toBeGreaterThan(1);
      expect(feed(dec, r, msgs)?.pixels).toEqual(raw);
    }
  });
});

describe('PixelStreamDecoder keyframe discipline', () => {
  const mk = () => new PixelStreamEncoder({ streamId: 7, encoding: 'delta_lz4', keyframeEvery: 1000, sub: SUB });

  it('rejects a delta without a keyframe and requests one (rate-limited to 1/s)', () => {
    const enc = mk();
    enc.encode(gradientFrame(SUB.count, 3, 0), 0n); // keyframe lost
    let now = 0;
    const onKeyframeNeeded = vi.fn();
    const dec = new PixelStreamDecoder({ onKeyframeNeeded, now: () => now });
    const r = new Reassembler();
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 1), 0n))?.status).toBe('waiting_keyframe');
    now = 500;
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 2), 0n))?.status).toBe('waiting_keyframe');
    expect(onKeyframeNeeded).toHaveBeenCalledTimes(1);
    expect(onKeyframeNeeded).toHaveBeenCalledWith(7);
    now = 1001;
    feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 3), 0n));
    expect(onKeyframeNeeded).toHaveBeenCalledTimes(2);
    enc.requestKeyframe();
    const raw = gradientFrame(SUB.count, 3, 4);
    const res = feed(dec, r, enc.encode(raw, 0n));
    expect(res?.status).toBe('ok');
    expect(res?.keyframe).toBe(true);
    expect(res?.pixels).toEqual(raw);
    expect(dec.stats.discardedDeltas).toBe(3);
  });

  it('a seq gap invalidates deltas until the next keyframe', () => {
    const enc = mk();
    const dec = new PixelStreamDecoder({ onKeyframeNeeded: () => undefined, now: () => 0 });
    const r = new Reassembler();
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 0), 0n))?.status).toBe('ok');
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 1), 0n))?.status).toBe('ok');
    enc.encode(gradientFrame(SUB.count, 3, 2), 0n); // dropped by the engine (drop-oldest)
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 3), 0n))?.status).toBe('waiting_keyframe');
    expect(dec.awaitingKeyframe).toBe(true);
    expect(dec.stats.gaps).toBe(1);
    enc.requestKeyframe();
    const raw = gradientFrame(SUB.count, 3, 4);
    expect(feed(dec, r, enc.encode(raw, 0n))?.pixels).toEqual(raw);
    expect(dec.awaitingKeyframe).toBe(false);
  });

  it('never applies a delta across an epoch change: waits for the new epoch keyframe', () => {
    const enc = mk();
    const needed: number[] = [];
    const dec = new PixelStreamDecoder({ onKeyframeNeeded: (id) => needed.push(id), now: () => 0 });
    const r = new Reassembler();
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 0), 0n))?.status).toBe('ok');
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 1), 0n))?.status).toBe('ok');
    // Recompile: a delta stamped with the new epoch but no keyframe (the engine must not send one).
    enc.epochLo = 2;
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 2), 0n))?.status).toBe('waiting_keyframe');
    expect(needed).toEqual([7]);
    // The keyframe the engine sends on the epoch change restarts the chain.
    enc.requestKeyframe();
    const key = gradientFrame(SUB.count, 3, 3);
    const k = feed(dec, r, enc.encode(key, 0n));
    expect(k).toMatchObject({ status: 'ok', keyframe: true, epochLo: 2 });
    expect(k?.pixels).toEqual(key);
    const next = gradientFrame(SUB.count, 3, 4);
    const d = feed(dec, r, enc.encode(next, 0n));
    expect(d).toMatchObject({ status: 'ok', keyframe: false, epochLo: 2 });
    expect(d?.pixels).toEqual(next);
  });

  it('handles seq wrap at 2³² without a gap', () => {
    const enc = new PixelStreamEncoder({
      streamId: 1,
      encoding: 'delta_lz4',
      keyframeEvery: 100,
      sub: SUB,
      firstSeq: 0xfffffffe,
    });
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    for (let t = 0; t < 5; t++) {
      const raw = gradientFrame(SUB.count, 3, t);
      expect(feed(dec, r, enc.encode(raw, 0n))?.pixels).toEqual(raw);
    }
    expect(dec.stats.gaps).toBe(0);
  });

  it('rejects a delta whose range/format differs from the keyframe', () => {
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    const key = new PixelStreamEncoder({ streamId: 1, encoding: 'delta_lz4', keyframeEvery: 100, sub: SUB });
    feed(dec, r, key.encode(gradientFrame(SUB.count, 3, 0), 0n));
    const raw = new Uint8Array(SUB.count * 3);
    const payload = concat(encodePixelsSubheader({ ...SUB, firstPixel: 10 }), lz4CompressBlock(raw));
    const msgs = encodeChunked(
      { kind: KIND.pixels, flags: FLAG.lz4 | FLAG.delta, streamId: 1, seq: 1, epochLo: 1, frameTimeNs: 0n },
      payload,
    );
    const res = feed(dec, r, msgs);
    expect(res?.status).toBe('error');
    expect(res?.error).toBe('delta_shape_mismatch');
  });
});

describe('PixelStreamDecoder validation', () => {
  const frame = (flags: number, sub: typeof SUB, data: Uint8Array, seq = 0) =>
    encodeChunked(
      { kind: KIND.pixels, flags, streamId: 1, seq, epochLo: 1, frameTimeNs: 0n },
      concat(encodePixelsSubheader(sub), data),
    );

  it('drops raw frames whose length does not match count × bpp', () => {
    const dec = new PixelStreamDecoder();
    const res = feed(dec, new Reassembler(), frame(FLAG.keyframe, SUB, new Uint8Array(SUB.count * 3 - 1)));
    expect(res?.status).toBe('error');
    expect(res?.error).toBe('length_mismatch');
  });

  it('drops lz4 frames that decode to the wrong size or are corrupt', () => {
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    const short = lz4CompressBlock(new Uint8Array(SUB.count * 3 - 3));
    expect(feed(dec, r, frame(FLAG.keyframe | FLAG.lz4, SUB, short, 0))?.error).toBe('length_mismatch');
    const long = lz4CompressBlock(new Uint8Array(SUB.count * 3 + 3));
    expect(feed(dec, r, frame(FLAG.keyframe | FLAG.lz4, SUB, long, 1))?.error).toBe('lz4_overflow');
    expect(feed(dec, r, frame(FLAG.keyframe | FLAG.lz4, SUB, Uint8Array.of(0x50, 1), 2))?.error).toBe('lz4_truncated');
  });

  it('rejects bad sub-headers and non-pixel kinds', () => {
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    expect(feed(dec, r, frame(FLAG.keyframe, { ...SUB, format: 9 }, new Uint8Array(0)))?.error).toBe(
      'subheader_bad_format',
    );
    const values = encodeChunked(
      { kind: KIND.values, flags: 0, streamId: 1, seq: 5, epochLo: 1, frameTimeNs: 0n },
      new Uint8Array(4),
    );
    expect(feed(dec, r, values)?.error).toBe('not_pixels');
  });

  it.each([
    [FORMAT.rgb8, 3],
    [FORMAT.rgb565, 2],
    [FORMAT.rgbw8, 4],
    [FORMAT.rgb16f, 6],
  ])('format %i has %i bytes per pixel', (format, bpp) => {
    const sub = { ...SUB, format, count: 10 };
    const raw = Uint8Array.from({ length: 10 * bpp }, (_, i) => i);
    const res = feed(new PixelStreamDecoder(), new Reassembler(), frame(FLAG.keyframe, sub, raw));
    expect(res?.pixels).toEqual(raw);
  });

  it('exposes the frozen/blackout flag', () => {
    const enc = new PixelStreamEncoder({ streamId: 1, encoding: 'raw', keyframeEvery: 1, sub: SUB });
    const res = feed(
      new PixelStreamDecoder(),
      new Reassembler(),
      enc.encode(gradientFrame(SUB.count, 3, 0), 0n, { frozen: true }),
    );
    expect(res?.frozen).toBe(true);
  });
});

describe('PixelStreamDecoder epoch hold (07 §5.2)', () => {
  it('holds (max 1, latest wins) frames of another epoch until the geometry matches', () => {
    const enc = new PixelStreamEncoder({
      streamId: 1,
      encoding: 'delta_lz4',
      keyframeEvery: 100,
      sub: SUB,
      epochLo: 2,
    });
    const dec = new PixelStreamDecoder();
    const r = new Reassembler();
    dec.setGeometryEpoch(1);
    expect(feed(dec, r, enc.encode(gradientFrame(SUB.count, 3, 0), 0n))?.status).toBe('held');
    const latest = gradientFrame(SUB.count, 3, 1);
    expect(feed(dec, r, enc.encode(latest, 0n))?.status).toBe('held');
    expect(dec.releaseHeld()).toBeNull();
    dec.setGeometryEpoch(2);
    const res = dec.releaseHeld();
    expect(res?.status).toBe('ok');
    expect(res?.pixels).toEqual(latest);
    expect(dec.releaseHeld()).toBeNull();
    const next = gradientFrame(SUB.count, 3, 2);
    expect(feed(dec, r, enc.encode(next, 0n))?.pixels).toEqual(next);
  });
});
