/**
 * Where a node created from the palette lands (07 §8.2): at the requested
 * point when that area is free, else at the nearest free grid position, so a
 * new card never hides (or is hidden under) an existing one and its ports
 * stay reachable for the next wire.
 *
 * Owner: canvas agent (integration).
 */

import { type NodeDescriptor } from '@/model';

import { NODE_METRICS } from './metrics';
import { nodeGeometry } from './nodeGeometry';
import { type Rect } from './viewportMath';

/** Nominal footprint of a new card before its descriptor-driven geometry exists. */
export const NEW_NODE_SIZE = {
  w: NODE_METRICS.width,
  h: NODE_METRICS.header + NODE_METRICS.thumbnail.h + 4 * NODE_METRICS.portRow,
} as const;

/** Clearance kept around existing cards (px at zoom 1). */
export const PLACEMENT_GAP = 24;

/** Search step (px at zoom 1); matches the snap grid scale. */
export const PLACEMENT_STEP = 24;

/** Rings searched before giving up and using the requested point. */
const MAX_RINGS = 60;

/** Moving left (against the data flow) counts this much more than moving right or down. */
const LEFTWARD_COST = 4;

/** Squared distance of a grid offset, leftward offsets weighted (graphs read left → right). */
function cost([dx, dy]: readonly [number, number]): number {
  const wx = dx < 0 ? dx * LEFTWARD_COST : dx;
  return wx * wx + dy * dy;
}

/**
 * The top-left of a free `size` rectangle nearest to `at` (Chebyshev rings on
 * a `PLACEMENT_STEP` grid, cheapest candidate first within a ring, where a
 * leftward step costs {@link LEFTWARD_COST}× a rightward or vertical one).
 * `occupied(rect)` answers whether any existing card intersects `rect`.
 */
export function freeSpot(
  at: readonly [number, number],
  occupied: (area: Rect) => boolean,
  size: { readonly w: number; readonly h: number } = NEW_NODE_SIZE,
): readonly [number, number] {
  const fits = (x: number, y: number): boolean =>
    !occupied({
      x: x - PLACEMENT_GAP,
      y: y - PLACEMENT_GAP,
      w: size.w + 2 * PLACEMENT_GAP,
      h: size.h + 2 * PLACEMENT_GAP,
    });
  if (fits(at[0], at[1])) return at;
  for (let ring = 1; ring <= MAX_RINGS; ring += 1) {
    const candidates: (readonly [number, number])[] = [];
    for (let i = -ring; i <= ring; i += 1) {
      candidates.push([i, -ring], [i, ring]);
      if (i !== -ring && i !== ring) candidates.push([-ring, i], [ring, i]);
    }
    candidates.sort((a, b) => cost(a) - cost(b) || a[1] - b[1] || b[0] - a[0]);
    for (const [cx, cy] of candidates) {
      const x = at[0] + cx * PLACEMENT_STEP;
      const y = at[1] + cy * PLACEMENT_STEP;
      if (fits(x, y)) return [x, y];
    }
  }
  return at;
}

/**
 * Footprint of a fresh card of `descriptor` at full detail (no wires yet):
 * the real height with its thumbnail and param rows, so placement keeps a
 * tall generator clear of the cards below it.
 */
export function cardSize(descriptor: NodeDescriptor): { readonly w: number; readonly h: number } {
  const g = nodeGeometry(
    {
      id: '',
      ty: descriptor.ty,
      label: null,
      params: {},
      bypass: false,
      onError: null,
      pos: [0, 0],
      subgraph: null,
    },
    descriptor,
    [],
    'full',
    false,
  );
  return { w: g.w, h: g.h };
}
