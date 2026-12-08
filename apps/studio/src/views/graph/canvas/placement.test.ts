import { describe, expect, it } from 'vitest';

import { freeSpot, NEW_NODE_SIZE, PLACEMENT_GAP } from './placement';
import { intersects, type Rect } from './viewportMath';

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
