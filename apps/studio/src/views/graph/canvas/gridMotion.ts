/**
 * The canvas dot grid during pan/zoom (B2 doc §6). At rest the grid is the
 * canvas' own background, positioned exactly for the viewport. Repositioning
 * a background repaints and re-rasterises the whole canvas, every frame of a
 * pan; under a software rasteriser that was a large share of the CPU a pan
 * took. So while the viewport moves, the grid is drawn by a separate
 * composited layer of the same background, rasterised once and moved by a
 * compositor transform: translated while panning, also scaled (about the
 * canvas centre) while zooming, until the cell size has drifted more than
 * `SCALE_BAND` from the rasterised one, which rebases the layer. Once the
 * viewport has been still for `SETTLE_MS` the exact background comes back,
 * so every resting frame (and every golden) is pixel-identical to the plain
 * background; only frames in motion show the transformed copy.
 *
 * Owner: canvas agent.
 */

import { type Viewport } from '../graphEditorStore';
import { GRID_WORLD_PX } from './viewportMath';

/** Size and phase of the grid for a viewport: `background-size` and `background-position` (screen px). */
export interface GridPhase {
  readonly cell: number;
  readonly x: number;
  readonly y: number;
}

/** Below this many screen px per cell the grid shows every 4th dot. */
const DENSE_CELL_PX = 10;

export function gridPhase(v: Viewport): GridPhase {
  const base = GRID_WORLD_PX * v.zoom;
  const cell = base < DENSE_CELL_PX ? base * 4 : base;
  return { cell, x: -((v.x * v.zoom) % cell), y: -((v.y * v.zoom) % cell) };
}

/** How long the viewport stays still before the exact background returns (ms). */
export const SETTLE_MS = 160;

/** The motion layer is rebased once the cell size differs from the rasterised one by more than this factor. */
export const SCALE_BAND = 1.2;

/** Margin of the motion layer around a `w × h` canvas, so that any transform within the band covers it. */
export function motionMargin(cell: number, w: number, h: number): { readonly x: number; readonly y: number } {
  const k = (SCALE_BAND - 1) / 2;
  return { x: Math.ceil(k * w + 2 * cell), y: Math.ceil(k * h + 2 * cell) };
}

/** `a` wrapped into (-period / 2, period / 2]. */
function wrap(a: number, period: number): number {
  const r = a - period * Math.round(a / period);
  return r <= -period / 2 ? r + period : r;
}

/**
 * The transform (scale `s` about the canvas centre, then translate) that moves a layer rasterised
 * at `base` onto the grid of `now`; null when the scale leaves the band (rebase).
 */
export function motionTransform(
  base: GridPhase,
  now: GridPhase,
  w: number,
  h: number,
): { readonly s: number; readonly tx: number; readonly ty: number } | null {
  const s = now.cell / base.cell;
  if (!(s <= SCALE_BAND && s >= 1 / SCALE_BAND)) return null;
  // Dots at canvas x = base.x + k·base.cell land at cx + s·(x − cx) + tx; they must sit on
  // now.x + j·now.cell. Any whole cell of slack is wrapped away, so |t| ≤ cell / 2.
  const cx = w / 2;
  const cy = h / 2;
  return {
    s,
    tx: wrap(now.x - cx - s * (base.x - cx), now.cell),
    ty: wrap(now.y - cy - s * (base.y - cy), now.cell),
  };
}

const px = (n: number): string => `${String(n)}px`;

/** Writes the grid of a canvas: the exact background at rest, the motion layer while the viewport moves. */
export class GridMotion {
  readonly #root: HTMLElement;
  readonly #layer: HTMLElement;
  readonly #settleMs: number;
  #base: GridPhase | null = null;
  #size = { w: 0, h: 0 };
  #last: Viewport | null = null;
  #timer: ReturnType<typeof setTimeout> | null = null;

  constructor(root: HTMLElement, layer: HTMLElement, settleMs: number = SETTLE_MS) {
    this.#root = root;
    this.#layer = layer;
    this.#settleMs = settleMs;
  }

  /** True while the motion layer draws the grid. */
  get moving(): boolean {
    return this.#base !== null;
  }

  /** The first viewport (and every resting one): the exact background, no motion layer. */
  rest(v: Viewport): void {
    this.#clearTimer();
    this.#last = v;
    this.#base = null;
    const p = gridPhase(v);
    this.#root.style.backgroundImage = '';
    this.#root.style.backgroundSize = `${px(p.cell)} ${px(p.cell)}`;
    this.#root.style.backgroundPosition = `${px(p.x)} ${px(p.y)}`;
    this.#layer.style.display = 'none';
  }

  /** A viewport change on a `w × h` canvas: moves the motion layer (rebasing it when needed), settles later. */
  move(v: Viewport, w: number, h: number): void {
    if (this.#last === null) {
      this.rest(v);
      return;
    }
    this.#last = v;
    const now = gridPhase(v);
    const sized = w === this.#size.w && h === this.#size.h;
    const t = this.#base === null || !sized ? null : motionTransform(this.#base, now, w, h);
    if (t === null) {
      this.#size = { w, h };
      this.#rebase(now);
    } else {
      this.#layer.style.transform = `translate(${px(t.tx)}, ${px(t.ty)}) scale(${String(t.s)})`;
    }
    this.#clearTimer();
    this.#timer = setTimeout(() => {
      this.#timer = null;
      if (this.#last !== null) this.rest(this.#last);
    }, this.#settleMs);
  }

  dispose(): void {
    this.#clearTimer();
  }

  #rebase(p: GridPhase): void {
    const { w, h } = this.#size;
    const m = motionMargin(p.cell, w, h);
    const s = this.#layer.style;
    s.left = px(-m.x);
    s.top = px(-m.y);
    s.width = px(w + 2 * m.x);
    s.height = px(h + 2 * m.y);
    s.backgroundSize = `${px(p.cell)} ${px(p.cell)}`;
    // The layer starts `m` before the canvas' padding box: shift the phase by the same amount.
    s.backgroundPosition = `${px(p.x + m.x)} ${px(p.y + m.y)}`;
    // Scale about the canvas centre (in layer coordinates).
    s.transformOrigin = `${px(m.x + w / 2)} ${px(m.y + h / 2)}`;
    s.transform = 'translate(0px, 0px) scale(1)';
    s.display = 'block';
    if (this.#base === null) this.#root.style.backgroundImage = 'none';
    this.#base = p;
  }

  #clearTimer(): void {
    if (this.#timer !== null) clearTimeout(this.#timer);
    this.#timer = null;
  }
}
