import { describe, expect, it } from 'vitest';

import { encodeChunked, FORMAT, gradientFrame, KIND, PixelStreamEncoder } from '../../tests/mock-engine/lxb1Encoder';

import { createDecodeHost, type DecoderOutMsg, type EncodedFrameMsg } from './decodeHost';
import { createHeader, parseHeader } from './lxb1';

/** Turns a single-chunk LXB1 message into the frame message the net worker posts. */
function toFrameMsg(msg: Uint8Array): EncodedFrameMsg {
  const h = createHeader();
  const err = parseHeader(msg, h);
  if (err !== null) throw new Error(err);
  const buf = msg.slice().buffer;
  return {
    t: 'frame',
    kind: h.kind,
    flags: h.flags,
    streamId: h.streamId,
    seq: h.seq,
    epochLo: h.epochLo,
    frameTimeLo: h.frameTimeLo,
    frameTimeHi: h.frameTimeHi,
    buffer: buf,
    offset: 32,
    length: h.payloadLen,
  };
}

function setup(poolSize = 3) {
  const out: DecoderOutMsg[] = [];
  const host = createDecodeHost({ post: (m) => out.push(m), poolSize, now: () => 0 });
  const enc = new PixelStreamEncoder({
    streamId: 3,
    encoding: 'delta_lz4',
    keyframeEvery: 4,
    sub: { firstPixel: 0, count: 50, format: FORMAT.rgb8, tap: 0, decimate: 1 },
  });
  const send = (t: number) => {
    const raw = gradientFrame(50, 3, t);
    for (const m of enc.encode(raw, 0n)) host.handle(toFrameMsg(m));
    return raw;
  };
  return { out, host, enc, send };
}

describe('decode host', () => {
  it('decodes pixel frames into pooled buffers and reuses released ones', () => {
    const { out, host, send } = setup();
    const raws = [0, 1, 2].map((t) => send(t));
    const px = out.filter((m) => m.t === 'pixels');
    expect(px).toHaveLength(3);
    px.forEach((m, i) => {
      expect(new Uint8Array(m.buffer, 0, m.length)).toEqual(raws[i]);
      expect(m).toMatchObject({ streamId: 3, count: 50, format: FORMAT.rgb8 });
    });
    // Pool exhausted: the next frame is dropped (not queued) but decoding state advances.
    send(3);
    expect(out.filter((m) => m.t === 'pixels')).toHaveLength(3);
    expect(host.stats()).toEqual([{ streamId: 3, delivered: 3, poolStarved: 1 }]);
    const first = px[0];
    if (first?.t === 'pixels') host.handle({ t: 'release', streamId: 3, buffer: first.buffer });
    const raw4 = send(4);
    const last = out.at(-1);
    expect(last?.t).toBe('pixels');
    if (last?.t === 'pixels') {
      expect(last.buffer).toBe(first?.t === 'pixels' ? first.buffer : null);
      expect(new Uint8Array(last.buffer, 0, last.length)).toEqual(raw4);
    }
  });

  it('reclaim forgets buffers a vanished consumer kept, so the stream delivers again', () => {
    const { out, host, send } = setup();
    for (const t of [0, 1, 2]) send(t);
    // The consumer (a terminated viewport worker) never returns these three buffers.
    send(3);
    expect(out.filter((m) => m.t === 'pixels')).toHaveLength(3);
    expect(host.stats()).toEqual([{ streamId: 3, delivered: 3, poolStarved: 1 }]);
    host.handle({ t: 'reclaim', streamId: 3 });
    const raw = send(4);
    const last = out.at(-1);
    expect(last?.t).toBe('pixels');
    if (last?.t === 'pixels') expect(new Uint8Array(last.buffer, 0, last.length)).toEqual(raw);
    expect(host.stats()).toEqual([{ streamId: 3, delivered: 4, poolStarved: 1 }]);
    // The budget holds again: three new buffers in flight, the next frame is dropped.
    for (const t of [5, 6]) send(t);
    send(7);
    expect(host.stats()).toEqual([{ streamId: 3, delivered: 6, poolStarved: 2 }]);
    host.handle({ t: 'reclaim', streamId: 99 });
  });

  it('asks for a keyframe after a lost frame', () => {
    const { out, host, enc } = setup();
    const msgs = [0, 1, 2].map((t) => enc.encode(gradientFrame(50, 3, t), 0n));
    for (const m of msgs[0] ?? []) host.handle(toFrameMsg(m));
    for (const m of msgs[2] ?? []) host.handle(toFrameMsg(m)); // seq 1 lost
    expect(out.map((m) => m.t)).toEqual(['pixels', 'keyframe_needed']);
    host.handle({ t: 'reset_stream', streamId: 3 });
    host.handle({ t: 'close_stream', streamId: 3 });
    expect(host.stats()).toEqual([]);
  });

  it('forwards surface frames unchanged', () => {
    const { out, host } = setup();
    const [m] = encodeChunked(
      { kind: KIND.surface, flags: 1, streamId: 8, seq: 0, epochLo: 1, frameTimeNs: 0n },
      new Uint8Array([1, 2, 3]),
    );
    if (m === undefined) throw new Error('no message');
    const f = toFrameMsg(m);
    host.handle(f);
    expect(out).toEqual([f]);
  });
});
