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
export function wireCurve(x0: number, y0: number, x1: number, y1: number): WireCurve {
  const dx = x1 - x0;
  const dy = Math.abs(y1 - y0);
  // Forward wires: half the horizontal distance; backward wires loop out further so they stay readable.
  const t = dx >= 0 ? Math.max(32, Math.min(240, dx * 0.5 + dy * 0.1)) : Math.min(320, 64 + -dx * 0.35 + dy * 0.15);
  return { x0, y0, c1x: x0 + t, c1y: y0, c2x: x1 - t, c2y: y1, x1, y1 };
}

/** Bounding box of the control polygon (contains the curve; cheap and conservative for culling). */
export function curveBounds(c: WireCurve): Rect {
  const x0 = Math.min(c.x0, c.c1x, c.c2x, c.x1);
  const x1 = Math.max(c.x0, c.c1x, c.c2x, c.x1);
  const y0 = Math.min(c.y0, c.c1y, c.c2y, c.y1);
  const y1 = Math.max(c.y0, c.c1y, c.c2y, c.y1);
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

/** Point at parameter `t` ∈ [0, 1]. */
export function curvePoint(c: WireCurve, t: number): readonly [number, number] {
  const u = 1 - t;
  const a = u * u * u;
  const b = 3 * u * u * t;
  const d = 3 * u * t * t;
  const e = t * t * t;
  return [a * c.x0 + b * c.c1x + d * c.c2x + e * c.x1, a * c.y0 + b * c.c1y + d * c.c2y + e * c.y1];
}

const SAMPLES = 32;

/** Sampled polyline of the curve (`SAMPLES + 1` points). */
export function curveSamples(c: WireCurve): readonly (readonly [number, number])[] {
  const pts: (readonly [number, number])[] = [];
  for (let i = 0; i <= SAMPLES; i += 1) pts.push(curvePoint(c, i / SAMPLES));
  return pts;
}

function segmentDistance(px: number, py: number, ax: number, ay: number, bx: number, by: number): number {
  const vx = bx - ax;
  const vy = by - ay;
  const len2 = vx * vx + vy * vy;
  const t = len2 === 0 ? 0 : Math.max(0, Math.min(1, ((px - ax) * vx + (py - ay) * vy) / len2));
  return Math.hypot(px - (ax + t * vx), py - (ay + t * vy));
}

/** Distance from a point to the curve (world units). */
export function distanceToCurve(c: WireCurve, x: number, y: number): number {
  const pts = curveSamples(c);
  let best = Number.POSITIVE_INFINITY;
  for (let i = 1; i < pts.length; i += 1) {
    const a = pts[i - 1];
    const b = pts[i];
    if (a === undefined || b === undefined) continue;
    best = Math.min(best, segmentDistance(x, y, a[0], a[1], b[0], b[1]));
  }
  return best;
}

function cross(ox: number, oy: number, ax: number, ay: number, bx: number, by: number): number {
  return (ax - ox) * (by - oy) - (ay - oy) * (bx - ox);
}

/** Proper or touching intersection of segments `ab` and `cd`. */
export function segmentsIntersect(
  a: readonly [number, number],
  b: readonly [number, number],
  c: readonly [number, number],
  d: readonly [number, number],
): boolean {
  const d1 = cross(c[0], c[1], d[0], d[1], a[0], a[1]);
  const d2 = cross(c[0], c[1], d[0], d[1], b[0], b[1]);
  const d3 = cross(a[0], a[1], b[0], b[1], c[0], c[1]);
  const d4 = cross(a[0], a[1], b[0], b[1], d[0], d[1]);
  // Touching counts (a cut through a sample point); fully collinear segments do not.
  if (d1 === 0 && d2 === 0 && d3 === 0 && d4 === 0) return false;
  return d1 * d2 <= 0 && d3 * d4 <= 0;
}

/** True when the polyline `points` crosses the curve (Ctrl-drag cut, 07 §8 gestures). */
export function polylineCrosses(c: WireCurve, points: readonly (readonly [number, number])[]): boolean {
  if (points.length < 2) return false;
  const pts = curveSamples(c);
  for (let i = 1; i < points.length; i += 1) {
    const p = points[i - 1];
    const q = points[i];
    if (p === undefined || q === undefined) continue;
    for (let j = 1; j < pts.length; j += 1) {
      const a = pts[j - 1];
      const b = pts[j];
      if (a !== undefined && b !== undefined && segmentsIntersect(p, q, a, b)) return true;
    }
  }
  return false;
}
