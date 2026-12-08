/**
 * Pan/zoom maths of the graph canvas (pure). `screen = (world − origin) · zoom`.
 * Zoom is anchored at the pointer (wheel / pinch) and clamped to
 * [`MIN_ZOOM`, `MAX_ZOOM`]; fit-to-bounds leaves a 48 px margin.
 *
 * Owner: canvas agent.
 */

import { type Viewport } from '../graphEditorStore';

export interface Rect {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

export function screenToWorld(_v: Viewport, _sx: number, _sy: number): readonly [number, number] {
  throw new Error('owner: canvas agent');
}

export function worldToScreen(_v: Viewport, _wx: number, _wy: number): readonly [number, number] {
  throw new Error('owner: canvas agent');
}

/** Zooms by `factor` keeping the world point under `(sx, sy)` fixed. */
export function zoomAt(_v: Viewport, _factor: number, _sx: number, _sy: number): Viewport {
  throw new Error('owner: canvas agent');
}

/** The viewport that shows `bounds` in a `w × h` canvas (zoom clamped, never above 1). */
export function fitBounds(_bounds: Rect, _w: number, _h: number): Viewport {
  throw new Error('owner: canvas agent');
}

/** The world rectangle visible in a `w × h` canvas, grown by `marginPx` screen pixels. */
export function visibleWorld(_v: Viewport, _w: number, _h: number, _marginPx: number): Rect {
  throw new Error('owner: canvas agent');
}

/** Wheel delta → zoom factor (trackpad pinch sends ctrlKey wheels; line/page modes normalised). */
export function wheelZoomFactor(_deltaY: number, _deltaMode: number, _ctrlKey: boolean): number {
  throw new Error('owner: canvas agent');
}
