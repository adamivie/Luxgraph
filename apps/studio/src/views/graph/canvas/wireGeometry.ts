/**
 * Wire curves (pure): horizontal-tangent cubic Béziers between port anchors,
 * reroute-node polylines, bounding boxes for culling, the midpoint where the
 * converter glyph sits, and distance-to-curve hit testing (sampled, ≤ 6 px
 * tolerance in screen space) for hover, click-select and Ctrl-drag wire cuts.
 *
 * Owner: canvas agent.
 */

import { type Rect } from './viewportMath';

export interface WireCurve {
  readonly x0: number;
  readonly y0: number;
  readonly c1x: number;
  readonly c1y: number;
  readonly c2x: number;
  readonly c2y: number;
  readonly x1: number;
  readonly y1: number;
}

/** The curve from an output anchor to an input anchor (tangent length grows with distance, also for backward wires). */
export function wireCurve(_x0: number, _y0: number, _x1: number, _y1: number): WireCurve {
  throw new Error('owner: canvas agent');
}

export function curveBounds(_c: WireCurve): Rect {
  throw new Error('owner: canvas agent');
}

/** Point at parameter `t` ∈ [0, 1]. */
export function curvePoint(_c: WireCurve, _t: number): readonly [number, number] {
  throw new Error('owner: canvas agent');
}

/** Distance from a point to the curve (world units). */
export function distanceToCurve(_c: WireCurve, _x: number, _y: number): number {
  throw new Error('owner: canvas agent');
}

/** True when the polyline `points` crosses the curve (Ctrl-drag cut, 07 §8 gestures). */
export function polylineCrosses(_c: WireCurve, _points: readonly (readonly [number, number])[]): boolean {
  throw new Error('owner: canvas agent');
}
