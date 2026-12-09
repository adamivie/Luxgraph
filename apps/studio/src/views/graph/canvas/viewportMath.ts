/**
 * Pan/zoom maths of the graph canvas (pure). `screen = (world − origin) · zoom`.
 * Zoom is anchored at the pointer (wheel / pinch) and clamped to
 * [`MIN_ZOOM`, `MAX_ZOOM`]; fit-to-bounds leaves a 48 px margin.
 *
 * Owner: canvas agent.
 */

import { LOD_THRESHOLDS, MAX_ZOOM, MIN_ZOOM, type Viewport } from '../graphEditorStore';

export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

/** The live viewport, read and followed without re-rendering (pan/zoom consumers that draw imperatively). */
export interface ViewportSource {
  readonly get: () => Viewport;
  readonly subscribe: (fn: (v: Viewport) => void) => () => void;
}

export function screenToWorld(v: Viewport, sx: number, sy: number): readonly [number, number] {
  return [v.x + sx / v.zoom, v.y + sy / v.zoom];
}

export function worldToScreen(v: Viewport, wx: number, wy: number): readonly [number, number] {
  return [(wx - v.x) * v.zoom, (wy - v.y) * v.zoom];
}

function clampZoom(z: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));
}

/** Zooms by `factor` keeping the world point under `(sx, sy)` fixed. */
export function zoomAt(v: Viewport, factor: number, sx: number, sy: number): Viewport {
  const zoom = clampZoom(v.zoom * (Number.isFinite(factor) && factor > 0 ? factor : 1));
  const [wx, wy] = screenToWorld(v, sx, sy);
  return { x: wx - sx / zoom, y: wy - sy / zoom, zoom };
}

/** Margin (screen px) left around fitted bounds. */
export const FIT_MARGIN_PX = 48;

/** The viewport that shows `bounds` in a `w × h` canvas (zoom clamped, never above 1). */
export function fitBounds(bounds: Rect, w: number, h: number): Viewport {
  const availW = Math.max(1, w - 2 * FIT_MARGIN_PX);
  const availH = Math.max(1, h - 2 * FIT_MARGIN_PX);
  const zoom = clampZoom(Math.min(1, availW / Math.max(1, bounds.w), availH / Math.max(1, bounds.h)));
  const cx = bounds.x + bounds.w / 2;
  const cy = bounds.y + bounds.h / 2;
  return { x: cx - w / 2 / zoom, y: cy - h / 2 / zoom, zoom };
}

/** A fitted view may cost at most this much zoom to keep the content clear of a corner overlay. */
export const CORNER_FIT_MIN_RATIO = 0.6;

/**
 * {@link fitBounds} that keeps the fitted content clear of an overlay in the canvas's
 * bottom-right corner (`corner`: its size including its inset from the edges; the minimap).
 * When the plain fit would put the content's box under the corner, the content is fitted into
 * the larger of the two clear areas (left of the corner, or above it), unless that costs more
 * than {@link CORNER_FIT_MIN_RATIO} of the zoom or drops the cards to a coarser level of detail
 * (full cards to compact, compact to blocks); then the plain fit stands (and the overlay steps
 * aside instead, `minimapCovers`).
 */
export function fitBoundsClear(
  bounds: Rect,
  w: number,
  h: number,
  corner: { readonly w: number; readonly h: number } | null,
): Viewport {
  const full = fitBounds(bounds, w, h);
  if (corner === null) return full;
  const [sx0, sy0] = worldToScreen(full, bounds.x, bounds.y);
  const [sx1, sy1] = worldToScreen(full, bounds.x + bounds.w, bounds.y + bounds.h);
  const clear = sx1 <= w - corner.w || sy1 <= h - corner.h || sx0 >= w || sy0 >= h;
  if (clear) return full;
  const left = fitBounds(bounds, Math.max(1, w - corner.w), h);
  const above = fitBounds(bounds, w, Math.max(1, h - corner.h));
  const best = left.zoom >= above.zoom ? left : above;
  return best.zoom >= full.zoom * CORNER_FIT_MIN_RATIO && lodBand(best.zoom) >= lodBand(full.zoom) ? best : full;
}

/** Level-of-detail band of a fitted zoom (with the LOD hysteresis margin, so a fit never flaps). */
function lodBand(zoom: number): number {
  const margin = 1.05;
  return zoom >= LOD_THRESHOLDS.full * margin ? 2 : zoom >= LOD_THRESHOLDS.compact * margin ? 1 : 0;
}

/** The world rectangle visible in a `w × h` canvas, grown by `marginPx` screen pixels. */
export function visibleWorld(v: Viewport, w: number, h: number, marginPx: number): Rect {
  const m = marginPx / v.zoom;
  return { x: v.x - m, y: v.y - m, w: w / v.zoom + 2 * m, h: h / v.zoom + 2 * m };
}

/** Wheel delta → zoom factor (trackpad pinch sends ctrlKey wheels; line/page modes normalised). */
export function wheelZoomFactor(deltaY: number, deltaMode: number, ctrlKey: boolean): number {
  // DOM_DELTA_LINE = 1, DOM_DELTA_PAGE = 2: normalise to pixels.
  const px = deltaMode === 1 ? deltaY * 16 : deltaMode === 2 ? deltaY * 400 : deltaY;
  // Pinch deltas are small and precise; mouse wheels are coarse.
  const k = ctrlKey ? 0.01 : 0.0015;
  const clamped = Math.max(-400, Math.min(400, px));
  return Math.exp(-clamped * k);
}

/** True when two rectangles overlap (touching edges count). */
export function intersects(a: Rect, b: Rect): boolean {
  return a.x <= b.x + b.w && b.x <= a.x + a.w && a.y <= b.y + b.h && b.y <= a.y + a.h;
}

/** The rectangle spanned by two corners. */
export function rectFromCorners(x0: number, y0: number, x1: number, y1: number): Rect {
  return { x: Math.min(x0, x1), y: Math.min(y0, y1), w: Math.abs(x1 - x0), h: Math.abs(y1 - y0) };
}

/**
 * The viewport that brings `rect` fully into a `w × h` canvas with
 * {@link FIT_MARGIN_PX} around it by panning only (the zoom stays), or
 * `v` itself when it is already visible. A rect too large for the current
 * zoom is fitted instead ({@link fitBounds}).
 */
export function revealRect(v: Viewport, rect: Rect, w: number, h: number): Viewport {
  const m = FIT_MARGIN_PX / v.zoom;
  const viewW = w / v.zoom;
  const viewH = h / v.zoom;
  if (rect.w + 2 * m > viewW || rect.h + 2 * m > viewH) return fitBounds(rect, w, h);
  const axis = (origin: number, span: number, lo: number, size: number): number => {
    if (lo - m < origin) return lo - m;
    if (lo + size + m > origin + span) return lo + size + m - span;
    return origin;
  };
  const x = axis(v.x, viewW, rect.x, rect.w);
  const y = axis(v.y, viewH, rect.y, rect.h);
  return x === v.x && y === v.y ? v : { x, y, zoom: v.zoom };
}

/** World size of a dot-grid cell (px at zoom 1). */
export const GRID_WORLD_PX = 24;

/** CSS transform of the node layer (world → screen). */
export function nodeLayerTransform(v: Viewport): string {
  return `scale(${String(v.zoom)}) translate(${String(-v.x)}px, ${String(-v.y)}px)`;
}
