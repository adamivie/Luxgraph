/**
 * Uniform-grid spatial index over node rectangles (world space) for
 * virtualisation, marquee selection, port hit tests and wire culling
 * (B2 doc §6). Incremental: a move updates only the moved nodes' buckets, so
 * dragging 50 nodes in a 2 000-node graph stays O(moved).
 *
 * Owner: canvas agent.
 */

import { type EntityId } from '@/model';

import { type Rect } from './viewportMath';

export class SpatialIndex {
  /** `cell` is the bucket edge in world units (default 256). */
  constructor(_cell?: number) {
    throw new Error('owner: canvas agent');
  }

  /** Inserts or moves a node's rectangle. */
  set(_id: EntityId, _rect: Rect): void {
    throw new Error('owner: canvas agent');
  }

  delete(_id: EntityId): void {
    throw new Error('owner: canvas agent');
  }

  /** Ids whose rectangle intersects `area` (unordered, no duplicates). */
  query(_area: Rect): readonly EntityId[] {
    throw new Error('owner: canvas agent');
  }

  /** The rectangle of a node, if indexed. */
  rectOf(_id: EntityId): Rect | undefined {
    throw new Error('owner: canvas agent');
  }

  /** Bounds of everything indexed (null when empty): minimap and "frame all". */
  bounds(): Rect | null {
    throw new Error('owner: canvas agent');
  }
}
