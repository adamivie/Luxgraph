/**
 * Where a node created from the palette lands (07 §8.2): at the requested
 * point when that area is free, else at the nearest free grid position, so a
 * new card never hides (or is hidden under) an existing one and its ports
 * stay reachable for the next wire.
 *
 * Owner: canvas agent (integration).
 */

import { NODE_METRICS } from './metrics';
import { type Rect } from './viewportMath';

/** Nominal footprint of a new card before its descriptor-driven geometry exists. */
export const NEW_NODE_SIZE = { w: NODE_METRICS.width, h: NODE_METRICS.header + NODE_METRICS.thumbnail.h + 4 * NODE_METRICS.portRow } as const;

/** Clearance kept around existing cards (px at zoom 1). */
export const PLACEMENT_GAP = 24;

/** Search step (px at zoom 1); matches the snap grid scale. */
export const PLACEMENT_STEP = 24;

/** Rings searched before giving up and using the requested point. */
const MAX_RINGS = 60;

/**
 * The top-left of a free `size` rectangle nearest to `at` (Chebyshev rings on
 * a `PLACEMENT_STEP` grid, closest Euclidean candidate first within a ring).
 * `occupied(rect)` answers whether any existing card intersects `rect`.
 */
export function freeSpot(
  at: readonly [number, number],
  occupied: (area: Rect) => boolean,
  size: { readonly w: number; readonly h: number } = NEW_NODE_SIZE,
): readonly [number, number] {
  const fits = (x: number, y: number): boolean =>
    !occupied({ x: x - PLACEMENT_GAP, y: y - PLACEMENT_GAP, w: size.w + 2 * PLACEMENT_GAP, h: size.h + 2 * PLACEMENT_GAP });
  if (fits(at[0], at[1])) return at;
  for (let ring = 1; ring <= MAX_RINGS; ring += 1) {
    const candidates: (readonly [number, number])[] = [];
    for (let i = -ring; i <= ring; i += 1) {
      candidates.push([i, -ring], [i, ring]);
      if (i !== -ring && i !== ring) candidates.push([-ring, i], [ring, i]);
    }
    candidates.sort((a, b) => a[0] * a[0] + a[1] * a[1] - (b[0] * b[0] + b[1] * b[1]) || a[1] - b[1] || a[0] - b[0]);
    for (const [cx, cy] of candidates) {
      const x = at[0] + cx * PLACEMENT_STEP;
      const y = at[1] + cy * PLACEMENT_STEP;
      if (fits(x, y)) return [x, y];
    }
  }
  return at;
}
