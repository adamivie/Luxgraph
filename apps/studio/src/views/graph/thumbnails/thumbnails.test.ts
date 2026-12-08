import { describe, expect, it } from 'vitest';

import { tapFramePayload } from '../../../../tests/mock-engine/mockGraphApi';
import { CODEC_RGBA8, encodeTapImage, isTapImageError, parseTapImage } from './imageFrame';
import { containRect, greyPixels, PAUSED_GREY } from './NodeThumbnail';
import {
  BUSY_RETRY_MS,
  decideTaps,
  desiredTaps,
  MAX_TAPS,
  SETTLE_MS,
  type TapCandidate,
  type TapDecisionInput,
  tapPriority,
} from './tapScheduler';
import { type BitmapLike, ThumbnailCache } from './thumbnailCache';

const cand = (node: string, over: Partial<TapCandidate> = {}): TapCandidate => ({
  node,
  port: 'out',
  preview: 'thumb',
  selected: false,
  hoveredSince: null,
  graphOutput: false,
  pinned: false,
  areaFraction: 0.05,
  editedAt: null,
  ...over,
});

const twelve = Array.from({ length: 12 }, (_, i) => cand(`n${String(i).padStart(2, '0')}`, { areaFraction: i / 100 }));

const input = (over: Partial<TapDecisionInput> = {}): TapDecisionInput => ({
  now: 10_000,
  candidates: twelve,
  open: new Set(),
  viewportSettledAt: 0,
  gestureActive: false,
  busy: new Map(),
  ...over,
});

describe('tap scheduler (07 §8.6, test 8)', () => {
  it('never holds more than 8 taps open for 12 visible nodes', () => {
    const set = decideTaps(input());
    expect(set).not.toBeNull();
    expect(set?.size).toBe(MAX_TAPS);
    // The biggest nodes win.
    expect(set?.has('n11')).toBe(true);
    expect(set?.has('n00')).toBe(false);
  });

  it('keeps the set while the viewport is unsettled or a gesture is active', () => {
    expect(decideTaps(input({ viewportSettledAt: 10_000 - SETTLE_MS + 1 }))).toBeNull();
    expect(decideTaps(input({ gestureActive: true }))).toBeNull();
  });

  it('ignores a single-tap churn but follows swaps and the selection', () => {
    const open = new Set(desiredTaps(input()).map((c) => c.node));
    // One node scrolls out of view: a single removal is below MIN_SET_CHANGE, the tap stays.
    const fewer = twelve.filter((c) => c.node !== 'n11').slice(-7);
    const keep = new Set([...fewer.map((c) => c.node), 'n11']);
    expect(decideTaps(input({ open: keep, candidates: fewer }))).toBeNull();
    // A swap (one in, one out) is two changes: followed.
    const swapped = twelve.map((c) => (c.node === 'n03' ? { ...c, areaFraction: 0.5 } : c));
    expect(decideTaps(input({ open, candidates: swapped }))?.has('n03')).toBe(true);
    const selected = twelve.map((c) => (c.node === 'n00' ? { ...c, selected: true } : c));
    const next = decideTaps(input({ open, candidates: selected }));
    expect(next?.has('n00')).toBe(true);
    expect(next?.size).toBe(MAX_TAPS);
  });

  it('closes a tap whose node left the graph even below MIN_SET_CHANGE, once settled', () => {
    const open = new Set(desiredTaps(input()).map((c) => c.node));
    // n11 is deleted: one removal, nothing to add (n03 had no room before and still ranks below).
    const rest = twelve.filter((c) => c.node !== 'n11');
    const exists = new Set(rest.map((c) => c.node));
    const kept = new Set(rest.slice(-7).map((c) => c.node));
    const openWithDead = new Set([...kept, 'n11']);
    // Without `exists` the single change is held back (the old behaviour: a stale tap stayed).
    expect(decideTaps(input({ open: openWithDead, candidates: rest.slice(-7) }))).toBeNull();
    const next = decideTaps(input({ open: openWithDead, candidates: rest.slice(-7), exists }));
    expect(next).not.toBeNull();
    expect(next?.has('n11')).toBe(false);
    // Not while the viewport moves.
    expect(
      decideTaps(input({ open: openWithDead, candidates: rest, exists, viewportSettledAt: 10_000 - 1 })),
    ).toBeNull();
    // Nothing dead: the usual hysteresis applies.
    expect(decideTaps(input({ open, exists: new Set(twelve.map((c) => c.node)) }))).toBeNull();
  });

  it('skips nodes refused as busy until the retry delay passes', () => {
    const busy = new Map([['n11', 10_000 - 10]]);
    expect(desiredTaps({ now: 10_000, candidates: twelve, busy }).some((c) => c.node === 'n11')).toBe(false);
    expect(desiredTaps({ now: 10_000 + BUSY_RETRY_MS, candidates: twelve, busy }).some((c) => c.node === 'n11')).toBe(
      true,
    );
  });

  it('ranks selection over hover over graph output', () => {
    const now = 5000;
    expect(tapPriority(cand('a', { selected: true }), now)).toBeGreaterThan(
      tapPriority(cand('b', { hoveredSince: 0 }), now),
    );
    expect(tapPriority(cand('b', { hoveredSince: 0 }), now)).toBeGreaterThan(
      tapPriority(cand('c', { graphOutput: true }), now),
    );
    expect(tapPriority(cand('d', { areaFraction: Number.NaN }), now)).toBe(0);
  });
});

describe('tap images', () => {
  it('round-trips the mock engine RGBA8 frames deterministically', () => {
    const params = { node: 'n1', port: 'out', preview: { thumb: [16, 9] } };
    const a = tapFramePayload(params, 3);
    expect(a).toEqual(tapFramePayload(params, 3));
    expect(a).not.toEqual(tapFramePayload(params, 4));
    const img = parseTapImage(a);
    if (isTapImageError(img) || img.kind !== 'rgba8') throw new Error('expected rgba8');
    expect([img.w, img.h]).toEqual([16, 9]);
    expect(img.texels[3]).toBe(255);
    expect(parseTapImage(encodeTapImage(img))).toEqual(img);
    expect(a[4]).toBe(CODEC_RGBA8);
  });

  it('parses scalar previews and reports short frames', () => {
    const img = parseTapImage(tapFramePayload({ node: 'n1', preview: 'scalar' }, 0));
    expect(img.kind).toBe('scalar');
    expect(isTapImageError(parseTapImage(new Uint8Array(3)))).toBe(true);
  });

  it('greys paused pixels towards luma and fits images into the slot', () => {
    const px = new Uint8ClampedArray([255, 0, 0, 255]);
    greyPixels(px, PAUSED_GREY);
    expect(px[0]).toBeLessThan(255);
    expect(px[1]).toBeGreaterThan(0);
    expect(px[3]).toBe(255);
    expect(containRect(192, 108, 96, 108)).toEqual([0, 27, 96, 54]);
  });
});

describe('ThumbnailCache', () => {
  const bmp = (w: number, h: number): BitmapLike & { closed: boolean } => {
    const b = {
      width: w,
      height: h,
      closed: false,
      close: () => {
        b.closed = true;
      },
    };
    return b;
  };

  it('evicts least recently stored bitmaps past its byte cap and closes them', () => {
    const cache = new ThumbnailCache<ReturnType<typeof bmp>>(2 * 10 * 10 * 4);
    const a = bmp(10, 10);
    const b = bmp(10, 10);
    const c = bmp(10, 10);
    cache.put('a', a, 1);
    cache.put('b', b, 2);
    cache.put('c', c, 3);
    expect(cache.get('a')).toBeUndefined();
    expect(a.closed).toBe(true);
    expect(cache.bytes()).toBe(800);
    cache.pause('b');
    expect(cache.get('b')?.live).toBe(false);
  });

  it('keeps a bounded scalar history', () => {
    const cache = new ThumbnailCache();
    for (let i = 0; i < 100; i += 1) cache.putScalar('k', i, [i, 0, 0, 1]);
    expect(cache.history('k').length).toBeLessThanOrEqual(60);
    expect(cache.history('k').at(-1)).toBe(99);
  });
});
