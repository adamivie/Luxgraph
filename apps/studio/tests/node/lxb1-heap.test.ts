import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';

import { describe, expect, it } from 'vitest';

import { FORMAT, gradientFrame, PixelStreamEncoder } from '../mock-engine/lxb1Encoder';
import { createHeader, parseHeader, Reassembler, reusableAllocator } from '../../src/preview/lxb1';
import { PixelStreamDecoder } from '../../src/preview/pixelDecoder';

/**
 * 07 §27.1 / M1 exit: "no heap growth over 10 k frames". Frames are encoded up
 * front (the encoder is test code and allocates); the measured loop is the
 * Studio path: header parse → reassembly → lz4 → delta XOR, on a 20 k-pixel
 * rgb8 delta_lz4 stream with keyframes and chunked (> 1 chunk) frames.
 */
setFlagsFromString('--expose-gc');
const gc = runInNewContext('gc') as () => void;

const PIXELS = 20_000;
const CYCLE = 60;

function encodeCycle(): Uint8Array[][] {
  const enc = new PixelStreamEncoder({
    streamId: 1,
    encoding: 'delta_lz4',
    keyframeEvery: 30,
    sub: { firstPixel: 0, count: PIXELS, format: FORMAT.rgb8, tap: 0, decimate: 1 },
    maxChunk: 16 * 1024,
  });
  return Array.from({ length: CYCLE }, (_, t) => enc.encode(gradientFrame(PIXELS, 3, t), BigInt(t)));
}

describe('LXB1 decode path: zero heap growth in steady state', () => {
  it('decodes 10 000 frames without growing the heap', () => {
    const frames = encodeCycle();
    const header = createHeader();
    const reassembler = new Reassembler(reusableAllocator());
    const decoder = new PixelStreamDecoder({ onKeyframeNeeded: () => undefined, now: () => 0 });
    let ok = 0;
    let firstView: Uint8Array | null = null;
    let sameView = true;

    const run = (n: number): void => {
      for (let i = 0; i < n; i++) {
        for (const m of frames[i % CYCLE] ?? []) {
          if (parseHeader(m, header) !== null) throw new Error('bad header');
          const f = reassembler.push(header, m);
          if (f === null) continue;
          const r = decoder.decode(f);
          if (r.status === 'ok') {
            ok++;
            firstView ??= r.pixels;
            if (r.pixels !== firstView) sameView = false;
          }
        }
      }
    };

    run(1000); // warm-up: buffers reach their steady-state size, JIT settles
    gc();
    gc();
    const before = process.memoryUsage().heapUsed;
    ok = 0;
    run(10_000);
    gc();
    gc();
    const after = process.memoryUsage().heapUsed;

    // Every frame decodes (the cycle restarts on a keyframe, so its seq jump is harmless).
    expect(ok).toBe(10_000);
    // The output view (and so its buffer) is reused for every frame.
    expect(sameView).toBe(true);
    // Retained growth: a single leaked 60 KB frame per 100 frames would be > 6 MB.
    expect(after - before).toBeLessThan(512 * 1024);
  });
});
