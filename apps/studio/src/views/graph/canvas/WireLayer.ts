/**
 * Imperative wire renderer: one `<canvas>` (2D context, DPR-aware) under the
 * node layer draws every visible wire per animation frame when something
 * changed (viewport, drag, hover, data). It runs in the wire worker on the
 * canvas' transferred `OffscreenCanvas` (`wireHost.ts`), or on the main
 * thread where that is unavailable. Wire colour is the **resolved** type
 * (07 §8.3, grey "?" when unresolved), width/dash from `PortLook.wire`; the
 * glow is a second, wider low-alpha stroke from the port token (no
 * `shadowBlur`, which is slow); low-FX draws a single stroke. Selected and
 * hovered wires brighten; the wire being dragged shows the drop class
 * (solid / converter preview / dashed explicit / dimmed invalid). Activity
 * pulses (07 §8.3) are driven by tap/values data and off in reduced motion.
 *
 * Culling: only wires whose bounds intersect the visible world rect are
 * stroked; draw cost is O(visible wires) (B2 doc §6).
 *
 * Owner: canvas agent.
 */

import { type DropClass, type EntityId, type PortLook, type WireStyle } from '@/model';

import { type Viewport } from '../graphEditorStore';
import { intersects, type Rect, visibleWorld } from './viewportMath';
import { curveBounds, type WireCurve } from './wireGeometry';

export interface WireDraw {
  readonly id: EntityId;
  readonly curve: WireCurve;
  readonly look: PortLook | null;
  readonly selected: boolean;
  readonly hovered: boolean;
  /** Pending (ghost) edge: dashed outline until confirmed (07 §4.5). */
  readonly ghost: 'create' | 'remove' | null;
  /** 1-frame-late data (07 §8.3 rate badge). */
  readonly late: boolean;
  /** Has a diagnostic (red underlay). */
  readonly error: boolean;
}

/** A node drawn as a coloured block (`blocks` LOD: no DOM cards, 07 §8.1). */
export interface BlockDraw {
  readonly id: EntityId;
  readonly rect: Rect;
  readonly color: string;
  readonly selected: boolean;
}

export interface WireScene {
  readonly viewport: Viewport;
  readonly wires: readonly WireDraw[];
  /** The wire being dragged, with the class of the port under the pointer. */
  readonly dragging: {
    readonly curve: WireCurve;
    readonly look: PortLook | null;
    readonly drop: DropClass | null;
  } | null;
  readonly blocks: readonly BlockDraw[];
  readonly lowFx: boolean;
  readonly reducedMotion: boolean;
}

export interface WireTheme {
  readonly portColors: Readonly<Record<string, string>>;
  readonly unresolved: string;
  readonly error: string;
  readonly ghost: string;
  readonly selection: string;
}

/** Core stroke width (screen px) per wire style (07 §8.3). */
const WIDTH: Readonly<Record<WireStyle, number>> = {
  thick: 3,
  medium: 2.2,
  thin: 1.6,
  'thin-dashed': 1.6,
  'thin-dotted': 1.6,
};

const DASH: Readonly<Record<WireStyle, readonly number[]>> = {
  thick: [],
  medium: [],
  thin: [],
  'thin-dashed': [6, 4],
  'thin-dotted': [1.5, 3.5],
};

/** How long an activity pulse brightens a wire (ms; `glow.pulse.activity`). */
const PULSE_MS = 460;

/** Where wires are drawn: the DOM canvas (main-thread fallback) or its transferred `OffscreenCanvas` (wire worker). */
export type WireSurface = HTMLCanvasElement | OffscreenCanvas;

type Context2D = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D;

function context2d(surface: WireSurface): Context2D | null {
  // No `HTMLCanvasElement` global in a worker.
  return typeof HTMLCanvasElement !== 'undefined' && surface instanceof HTMLCanvasElement
    ? surface.getContext('2d')
    : (surface as OffscreenCanvas).getContext('2d');
}

export class WireLayer {
  readonly #canvas: WireSurface;
  readonly #ctx: Context2D | null;
  readonly #theme: WireTheme;
  #w = 0;
  #h = 0;
  #dpr = 1;
  #last: WireScene | null = null;
  #sizeChanged = true;
  readonly #pulses = new Map<EntityId, number>();
  #disposed = false;

  constructor(canvas: WireSurface, theme: WireTheme) {
    this.#canvas = canvas;
    this.#ctx = context2d(canvas);
    this.#theme = theme;
  }

  /** Resizes the backing store (CSS px × DPR). */
  resize(w: number, h: number, dpr: number): void {
    if (w === this.#w && h === this.#h && dpr === this.#dpr) return;
    this.#w = w;
    this.#h = h;
    this.#dpr = dpr;
    this.#canvas.width = Math.max(1, Math.round(w * dpr));
    this.#canvas.height = Math.max(1, Math.round(h * dpr));
    this.#sizeChanged = true;
  }

  /**
   * Draws the scene (call from the frame scheduler; skips when unchanged).
   * Returns true while something animates (pulses), so the caller schedules
   * another frame.
   */
  draw(scene: WireScene, now: number = performance.now()): boolean {
    const ctx = this.#ctx;
    if (ctx === null || this.#disposed) return false;
    for (const [id, at] of this.#pulses) if (now - at > PULSE_MS) this.#pulses.delete(id);
    const animating = !scene.reducedMotion && this.#pulses.size > 0;
    if (scene === this.#last && !this.#sizeChanged && !animating) return false;
    this.#last = scene;
    this.#sizeChanged = false;
    const { viewport: v } = scene;
    const k = this.#dpr * v.zoom;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this.#canvas.width, this.#canvas.height);
    ctx.setTransform(k, 0, 0, k, -v.x * k, -v.y * k);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    const view = visibleWorld(v, this.#w, this.#h, 32);
    const px = 1 / v.zoom;

    for (const w of scene.wires) {
      if (!intersects(curveBounds(w.curve), view)) continue;
      const style = w.look?.wire ?? 'thin-dashed';
      const color =
        w.look === null ? this.#theme.unresolved : (this.#theme.portColors[w.look.color] ?? this.#theme.unresolved);
      const pulse = scene.reducedMotion ? 0 : this.#pulseLevel(w.id, now);
      const emphasis = w.selected || w.hovered;
      let width = WIDTH[style] + (emphasis ? 1 : 0);
      let alpha = w.ghost === 'remove' ? 0.3 : emphasis ? 1 : 0.82;
      if (w.ghost === 'create') alpha = 0.75;
      if (w.error) this.#stroke(ctx, w.curve, this.#theme.error, (width + 4) * px, 0.45, []);
      if (!scene.lowFx || emphasis)
        this.#stroke(
          ctx,
          w.curve,
          w.selected ? this.#theme.selection : color,
          (width * 3.2 + pulse * 4) * px,
          0.16 + pulse * 0.3,
          [],
        );
      width += pulse * 1.2;
      alpha = Math.min(1, alpha + pulse * 0.2);
      const dash = w.ghost === 'create' ? [5, 4] : w.late ? [2, 3] : DASH[style];
      this.#stroke(
        ctx,
        w.curve,
        w.ghost === 'create' ? this.#theme.ghost : color,
        width * px,
        alpha,
        dash.map((d) => d * px),
      );
    }

    if (scene.dragging !== null) {
      const d = scene.dragging;
      const color =
        d.look === null ? this.#theme.unresolved : (this.#theme.portColors[d.look.color] ?? this.#theme.unresolved);
      const kind = d.drop?.kind;
      const alpha = kind === 'none' ? 0.35 : 1;
      const dash = kind === 'explicit' || kind === 'none' ? [6 * px, 4 * px] : [];
      if (!scene.lowFx) this.#stroke(ctx, d.curve, color, 8 * px, 0.18 * alpha, []);
      this.#stroke(ctx, d.curve, kind === 'none' ? this.#theme.error : color, 2.4 * px, alpha, dash);
    }

    for (const b of scene.blocks) {
      if (!intersects(b.rect, view)) continue;
      ctx.globalAlpha = 0.9;
      ctx.fillStyle = b.color;
      ctx.fillRect(b.rect.x, b.rect.y, b.rect.w, b.rect.h);
      if (b.selected) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = this.#theme.selection;
        ctx.lineWidth = 2 * px;
        ctx.setLineDash([]);
        ctx.strokeRect(b.rect.x, b.rect.y, b.rect.w, b.rect.h);
      }
    }
    ctx.globalAlpha = 1;
    return animating;
  }

  #pulseLevel(id: EntityId, now: number): number {
    const at = this.#pulses.get(id);
    if (at === undefined) return 0;
    const t = (now - at) / PULSE_MS;
    return t >= 1 ? 0 : 1 - t;
  }

  #stroke(ctx: Context2D, c: WireCurve, color: string, width: number, alpha: number, dash: readonly number[]): void {
    ctx.globalAlpha = alpha;
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.setLineDash(dash);
    ctx.beginPath();
    ctx.moveTo(c.x0, c.y0);
    ctx.bezierCurveTo(c.c1x, c.c1y, c.c2x, c.c2y, c.x1, c.y1);
    ctx.stroke();
  }

  /** Activity pulse on a wire (source thumbnail/value changed). */
  pulse(edge: EntityId, at: number): void {
    this.#pulses.set(edge, at);
  }

  dispose(): void {
    this.#disposed = true;
    this.#pulses.clear();
    this.#last = null;
  }
}
