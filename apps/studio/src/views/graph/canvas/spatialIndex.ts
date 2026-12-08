/**
 * Uniform-grid spatial index over node rectangles (world space) for
 * virtualisation, marquee selection, port hit tests and wire culling
 * (B2 doc §6). Incremental: a move updates only the moved nodes' buckets, so
 * dragging 50 nodes in a 2 000-node graph stays O(moved).
 *
 * Owner: canvas agent.
 */

import { type EntityId } from '@/model';

import { intersects, type Rect } from './viewportMath';

/** Cell coordinates are offset into [0, 2^24) per axis and packed into one safe integer. */
const CELL_OFFSET = 2 ** 23;
const CELL_SPAN = 2 ** 24;

function cellKey(x: number, y: number): number {
  return (x + CELL_OFFSET) * CELL_SPAN + (y + CELL_OFFSET);
}

export class SpatialIndex {
  readonly #cell: number;
  readonly #rects = new Map<EntityId, Rect>();
  /** Buckets by packed cell key (numbers: no string building per cell on the per-frame query path). */
  readonly #buckets = new Map<number, Set<EntityId>>();
  #bounds: Rect | null = null;
  #boundsDirty = false;

  /** `cell` is the bucket edge in world units (default 256). */
  constructor(cell = 256) {
    this.#cell = cell > 0 && Number.isFinite(cell) ? cell : 256;
  }

  get size(): number {
    return this.#rects.size;
  }

  #cells(r: Rect, fn: (key: number) => void): void {
    const c = this.#cell;
    const x0 = Math.floor(r.x / c);
    const y0 = Math.floor(r.y / c);
    const x1 = Math.floor((r.x + r.w) / c);
    const y1 = Math.floor((r.y + r.h) / c);
    for (let x = x0; x <= x1; x += 1) for (let y = y0; y <= y1; y += 1) fn(cellKey(x, y));
  }

  /** Inserts or moves a node's rectangle. */
  set(id: EntityId, rect: Rect): void {
    const old = this.#rects.get(id);
    if (old !== undefined) {
      if (old.x === rect.x && old.y === rect.y && old.w === rect.w && old.h === rect.h) return;
      this.#unbucket(id, old);
    }
    this.#rects.set(id, rect);
    this.#cells(rect, (k) => {
      let b = this.#buckets.get(k);
      if (b === undefined) {
        b = new Set();
        this.#buckets.set(k, b);
      }
      b.add(id);
    });
    this.#boundsDirty = true;
  }

  delete(id: EntityId): void {
    const old = this.#rects.get(id);
    if (old === undefined) return;
    this.#unbucket(id, old);
    this.#rects.delete(id);
    this.#boundsDirty = true;
  }

  #unbucket(id: EntityId, r: Rect): void {
    this.#cells(r, (k) => {
      const b = this.#buckets.get(k);
      if (b === undefined) return;
      b.delete(id);
      if (b.size === 0) this.#buckets.delete(k);
    });
  }

  /** Ids whose rectangle intersects `area` (unordered, no duplicates). */
  query(area: Rect): readonly EntityId[] {
    const out = new Set<EntityId>();
    const c = this.#cell;
    const spanCells =
      (Math.floor((area.x + area.w) / c) - Math.floor(area.x / c) + 1) *
      (Math.floor((area.y + area.h) / c) - Math.floor(area.y / c) + 1);
    if (spanCells > this.#buckets.size) {
      // Zoomed far out: scanning occupied buckets beats walking empty cells.
      for (const [id, r] of this.#rects) if (intersects(r, area)) out.add(id);
      return [...out];
    }
    this.#cells(area, (k) => {
      const b = this.#buckets.get(k);
      if (b === undefined) return;
      for (const id of b) {
        if (out.has(id)) continue;
        const r = this.#rects.get(id);
        if (r !== undefined && intersects(r, area)) out.add(id);
      }
    });
    return [...out];
  }

  /** The rectangle of a node, if indexed. */
  rectOf(id: EntityId): Rect | undefined {
    return this.#rects.get(id);
  }

  /** Every indexed id. */
  ids(): IterableIterator<EntityId> {
    return this.#rects.keys();
  }

  /** Bounds of everything indexed (null when empty): minimap and "frame all". */
  bounds(): Rect | null {
    if (!this.#boundsDirty) return this.#bounds;
    let x0 = Number.POSITIVE_INFINITY;
    let y0 = Number.POSITIVE_INFINITY;
    let x1 = Number.NEGATIVE_INFINITY;
    let y1 = Number.NEGATIVE_INFINITY;
    for (const r of this.#rects.values()) {
      x0 = Math.min(x0, r.x);
      y0 = Math.min(y0, r.y);
      x1 = Math.max(x1, r.x + r.w);
      y1 = Math.max(y1, r.y + r.h);
    }
    this.#bounds = this.#rects.size === 0 ? null : { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
    this.#boundsDirty = false;
    return this.#bounds;
  }
}
