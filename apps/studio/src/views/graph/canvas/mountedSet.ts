/**
 * Which node cards are mounted (B2 doc §6): the cards intersecting the
 * visible world rect, plus an overscan margin at `full` LOD so pans reveal no
 * gaps, kept mounted with hysteresis until they are a screen away (no churn
 * on back-and-forth pans), plus the selected and dragged nodes (focus and
 * drag survive scrolling), in document order (stable DOM and focus order).
 *
 * Cards on screen mount at once; overscan cards (off screen by definition)
 * are admitted a few per animation frame, and only while the zoom holds
 * still: the overscan is there for pans, and while zooming its ring moves
 * every frame, so cards admitted into it would mostly be thrown away. A LOD change re-renders every
 * mounted card with new geometry, and the overscan ring is ~2/3 of the
 * mounted cards at `full` LOD, so mounting it in the same task as the visible
 * ones made each full ↔ compact crossing one long main-thread task.
 *
 * `MountedSet` memoises the result by content: a pan that does not change
 * the set yields the same array, so the canvas does not re-render.
 *
 * Owner: canvas agent.
 */

import { type EntityId } from '@/model';

import { type Lod, type Viewport } from '../graphEditorStore';
import { FrameCoalescer, type FrameSource } from './frameCoalescer';
import { intersects, type Rect, visibleWorld } from './viewportMath';

/** At `full` LOD cards mount this fraction of a screen beyond the viewport; compact cards mount on screen only. */
export const VISIBLE_MARGIN = 0.25;

/** Mounted cards stay mounted until they are this many screens away. */
export const KEEP_MARGIN = 1;

/** Overscan cards admitted per animation frame. */
export const OVERSCAN_PER_FRAME = 8;

export interface MountInputs {
  /** Node ids in document order. */
  readonly order: readonly EntityId[];
  /** Ids whose rect intersects `rect` (the spatial index). */
  readonly query: (rect: Rect) => readonly EntityId[];
  /** The indexed rect of an id. */
  readonly rectOf: (id: EntityId) => Rect | undefined;
  readonly lod: Lod;
  readonly size: { readonly w: number; readonly h: number };
  /** False only without layout (no ResizeObserver, e.g. jsdom): then every node counts as visible. */
  readonly layout: boolean;
  readonly selected: Iterable<EntityId>;
  readonly dragged: Iterable<EntityId>;
}

const NONE: readonly EntityId[] = [];

export function sameIds(a: readonly EntityId[], b: readonly EntityId[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
  return true;
}

/**
 * The mounted set of one graph level. `get` is a pure read of the current
 * state for a viewport (memoised; safe to call from `useSyncExternalStore`);
 * `subscribe` reports when overscan admission changed the set.
 */
export class MountedSet {
  readonly #frames: FrameCoalescer;
  readonly #listeners = new Set<() => void>();
  /** Cards mounted by the last computation (visible, retained and admitted overscan). */
  #mounted = new Set<EntityId>();
  /** Overscan cards allowed in (admitted on frames). */
  readonly #admitted = new Set<EntityId>();
  /** Overscan cards waiting for admission (all off screen, so their order does not matter). */
  #pending: readonly EntityId[] = NONE;
  #lod: Lod | null = null;
  /** Zoom of the last computation, and as of the last frame (admission waits for it to hold still). */
  #zoom = Number.NaN;
  #zoomAtFrame = Number.NaN;
  #version = 0;
  #memo: { readonly v: Viewport; readonly input: MountInputs; readonly version: number } | null = null;
  #ids: readonly EntityId[] = NONE;

  constructor(frames: FrameSource) {
    this.#frames = new FrameCoalescer(frames, () => this.#tick());
  }

  readonly subscribe = (fn: () => void): (() => void) => {
    this.#listeners.add(fn);
    return () => this.#listeners.delete(fn);
  };

  get(v: Viewport, input: MountInputs): readonly EntityId[] {
    const memo = this.#memo;
    if (memo !== null && memo.v === v && memo.input === input && memo.version === this.#version) return this.#ids;
    this.#memo = { v, input, version: this.#version };
    const next = this.#compute(v, input);
    if (!sameIds(next, this.#ids)) this.#ids = next;
    if (this.#pending.length > 0) this.#frames.schedule();
    return this.#ids;
  }

  dispose(): void {
    this.#frames.dispose();
    this.#listeners.clear();
  }

  #compute(v: Viewport, input: MountInputs): readonly EntityId[] {
    this.#pending = NONE;
    this.#zoom = v.zoom;
    if (input.lod === 'blocks') {
      this.#reset(input.lod);
      return NONE;
    }
    const hasSize = input.size.w > 0 && input.size.h > 0;
    // Until the canvas is measured nothing is mounted (a 2 000-node first render would mount every card).
    if (!hasSize && input.layout) return NONE;
    const ids = new Set<EntityId>();
    if (hasSize) {
      // A LOD change re-renders every mounted card: retained and admitted ones are dropped then.
      if (input.lod !== this.#lod) this.#reset(input.lod);
      const { w, h } = input.size;
      const span = Math.max(w, h);
      // One index query (the keep rect); the visible and overscan rects nest inside it.
      const far = input.query(visibleWorld(v, w, h, KEEP_MARGIN * span));
      const view = visibleWorld(v, w, h, 0);
      const near = input.lod === 'full' ? visibleWorld(v, w, h, VISIBLE_MARGIN * span) : null;
      const mounted = new Set<EntityId>();
      const overscan: EntityId[] = [];
      for (const id of far) {
        const r = input.rectOf(id);
        if (r === undefined) continue;
        if (intersects(r, view) || this.#mounted.has(id)) mounted.add(id);
        else if (near !== null && intersects(r, near)) overscan.push(id);
      }
      const keep = new Set(far);
      for (const id of this.#admitted) if (!keep.has(id)) this.#admitted.delete(id);
      const pending: EntityId[] = [];
      for (const id of overscan) {
        if (this.#admitted.has(id)) mounted.add(id);
        else pending.push(id);
      }
      this.#pending = pending;
      this.#mounted = mounted;
      for (const id of mounted) ids.add(id);
    } else {
      for (const id of input.order) ids.add(id);
    }
    const known = new Set(input.order);
    for (const id of input.selected) if (known.has(id)) ids.add(id);
    for (const id of input.dragged) ids.add(id);
    return input.order.filter((id) => ids.has(id));
  }

  #reset(lod: Lod): void {
    this.#lod = lod;
    this.#mounted = new Set();
    this.#admitted.clear();
  }

  /** One frame: admits a batch of overscan if the zoom held still since the last frame, else waits a frame. */
  #tick(): boolean {
    if (this.#pending.length === 0) return false;
    if (!Object.is(this.#zoom, this.#zoomAtFrame)) {
      this.#zoomAtFrame = this.#zoom;
      return true;
    }
    this.#admit();
    return false;
  }

  #admit(): void {
    for (const id of this.#pending.slice(0, OVERSCAN_PER_FRAME)) this.#admitted.add(id);
    this.#pending = NONE;
    this.#version += 1;
    for (const fn of [...this.#listeners]) fn();
  }
}
