import { describe, expect, it } from 'vitest';

import { NODE_DESCRIPTORS } from '@/gen/nodes';

import { cardSize, freeSpot, NEW_NODE_SIZE, PLACEMENT_GAP } from './placement';
import { FIT_MARGIN_PX, fitBounds, intersects, type Rect, revealRect } from './viewportMath';

const occupiedBy =
  (rects: readonly Rect[]) =>
  (area: Rect): boolean =>
    rects.some((r) => intersects(r, area));

describe('freeSpot', () => {
  it('keeps the requested point when it is free', () => {
    expect(freeSpot([100, 100], occupiedBy([]))).toEqual([100, 100]);
    expect(freeSpot([1000, 0], occupiedBy([{ x: 0, y: 0, w: 216, h: 400 }]))).toEqual([1000, 0]);
  });

  it('moves a node off an existing card to the nearest free spot', () => {
    const card: Rect = { x: 0, y: 0, w: 216, h: 400 };
    const [x, y] = freeSpot([-24, 200], occupiedBy([card]));
    const placed: Rect = { x, y, w: NEW_NODE_SIZE.w, h: NEW_NODE_SIZE.h };
    expect(intersects(placed, card)).toBe(false);
    // Nearest: it clears the card with the gap, not far away.
    expect(Math.hypot(x + 24, y - 200)).toBeLessThan(card.w + NEW_NODE_SIZE.w + 3 * PLACEMENT_GAP);
  });

  it('prefers the downstream (right-hand) side of a blocking card', () => {
    const card: Rect = { x: 0, y: 0, w: 216, h: 2000 };
    const [x] = freeSpot([0, 500], occupiedBy([card]));
    expect(x).toBeGreaterThanOrEqual(card.w + PLACEMENT_GAP);
  });

  it('finds room in a crowded neighbourhood and is deterministic', () => {
    const rects: Rect[] = [];
    for (let i = 0; i < 5; i += 1)
      for (let j = 0; j < 5; j += 1) rects.push({ x: i * 260, y: j * 320, w: 216, h: 300 });
    const a = freeSpot([500, 600], occupiedBy(rects));
    expect(freeSpot([500, 600], occupiedBy(rects))).toEqual(a);
    const placed: Rect = { x: a[0], y: a[1], w: NEW_NODE_SIZE.w, h: NEW_NODE_SIZE.h };
    expect(rects.some((r) => intersects(r, placed))).toBe(false);
  });

  it('falls back to the requested point when nothing is free nearby', () => {
    expect(freeSpot([5, 5], () => true)).toEqual([5, 5]);
  });
});

describe('cardSize and revealRect (verification fix, M1c B2)', () => {
  it('measures a full card from its descriptor, taller for more ports', () => {
    const few = NODE_DESCRIPTORS.find((d) => d.ty === 'lux.gen.solid@1');
    const many = NODE_DESCRIPTORS.find((d) => d.ty === 'lux.gen.plasma@1');
    if (few === undefined || many === undefined) throw new Error('missing descriptors');
    const a = cardSize(few);
    const b = cardSize(many);
    expect(a.w).toBeGreaterThan(0);
    expect(a.h).toBeGreaterThan(0);
    expect(b.h).toBeGreaterThanOrEqual(a.h);
  });

  it('leaves the viewport alone when the rect is already visible', () => {
    const v = { x: 0, y: 0, zoom: 1 };
    expect(revealRect(v, { x: 100, y: 100, w: 200, h: 100 }, 1000, 800)).toBe(v);
  });

  it('pans just enough to show a rect below or left of the view, keeping zoom', () => {
    const v = { x: 0, y: 0, zoom: 1 };
    const below = revealRect(v, { x: 100, y: 900, w: 200, h: 100 }, 1000, 800);
    expect(below.zoom).toBe(1);
    expect(below.x).toBe(0);
    expect(below.y).toBe(900 + 100 + FIT_MARGIN_PX - 800);
    const left = revealRect(v, { x: -300, y: 100, w: 200, h: 100 }, 1000, 800);
    expect(left.x).toBe(-300 - FIT_MARGIN_PX);
    expect(left.y).toBe(0);
  });

  it('fits a rect larger than the view', () => {
    const v = { x: 0, y: 0, zoom: 1 };
    const big = { x: 0, y: 0, w: 5000, h: 100 };
    expect(revealRect(v, big, 1000, 800)).toEqual(fitBounds(big, 1000, 800));
  });
});
