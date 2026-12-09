import { describe, expect, it } from 'vitest';

import { POSTER_WINDOW_MS, PosterFrames } from './useClipThumbnails';

const frame = (v: number): Uint8ClampedArray => new Uint8ClampedArray(4).fill(v);

describe('PosterFrames (clip posters, C1 §6.1)', () => {
  it("keeps a strobe's lit frame when the poster mark falls on its off phase", () => {
    // Neon Garden's "Strobe bars": 4 Hz at 50 % duty, sampled at 15 Hz: lit, lit, dark, dark…
    const p = new PosterFrames();
    for (let i = 0; i < 30; i += 1) {
      const on = Math.floor(i / 2) % 2 === 0;
      p.offer('t', on ? 100 : 0, i * 66, () => frame(on ? 200 : 0));
    }
    // The last two frames (i = 28, 29) are lit; end on dark ones instead.
    p.offer('t', 0, 30 * 66, () => frame(0));
    p.offer('t', 0, 31 * 66, () => frame(0));
    expect(p.take('t')?.[0]).toBe(200);
  });

  it('prefers the more lit frame and copies only the frames it keeps', () => {
    const p = new PosterFrames();
    let copies = 0;
    const offer = (lit: number, at: number, v: number): void => {
      p.offer('t', lit, at, () => {
        copies += 1;
        return frame(v);
      });
    };
    offer(10, 0, 1);
    offer(50, 66, 2);
    offer(20, 132, 3);
    expect(p.take('t')?.[0]).toBe(2);
    expect(copies).toBe(2);
  });

  it('lets a stale candidate go, so a clip that changed look leaves a recent poster', () => {
    const p = new PosterFrames();
    p.offer('t', 500, 0, () => frame(1));
    p.offer('t', 40, POSTER_WINDOW_MS + 1, () => frame(2));
    expect(p.take('t')?.[0]).toBe(2);
  });

  it('leaves no poster for a clip that stayed dark, or a track it forgot', () => {
    const p = new PosterFrames();
    p.offer('t', 0, 0, () => frame(0));
    expect(p.take('t')).toBeNull();
    p.offer('u', 9, 0, () => frame(9));
    p.forget('u');
    expect(p.take('u')).toBeNull();
    expect(p.take('nope')).toBeNull();
  });
});
