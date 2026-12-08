/**
 * Geometry for the Stage viewport's SVG overlays (07 §10.6): the wiring
 * visualizer (§9.5: the wire path through a prop's pixels in wire order, IN
 * and END markers, arrowheads along the path) and the prop-name labels
 * (toggled with `N`). Both read the engine's pixel geometry (LXPG world
 * positions, wire order within each emitter range) and are projected to the
 * screen by the viewport on every camera change.
 *
 * Owner: stage agent.
 */

import { type Vec3 } from '@/model';
import { type PixelGeometry } from '@/viewport';

import { type EmitterRange } from './stageContext';

/** Most points drawn per wire path; longer props are sampled evenly (first and last always kept). */
export const MAX_WIRE_POINTS = 1500;

function at(pos: Float32Array, i: number): Vec3 {
  return [pos[i * 3] ?? 0, pos[i * 3 + 1] ?? 0, pos[i * 3 + 2] ?? 0];
}

/**
 * World positions along an emitter's wire path, in wire order: every pixel up to
 * `maxPoints`, else an even sample that always includes the first and the last pixel.
 * Empty when the geometry has no positions or the range is outside it.
 */
export function wirePath(geom: PixelGeometry, range: EmitterRange, maxPoints = MAX_WIRE_POINTS): Vec3[] {
  const pos = geom.pos;
  if (pos === null || range.len === 0 || range.first + range.len > geom.len) return [];
  const last = range.first + range.len - 1;
  if (range.len <= maxPoints) {
    const out: Vec3[] = [];
    for (let i = range.first; i <= last; i++) out.push(at(pos, i));
    return out;
  }
  const out: Vec3[] = [];
  const n = Math.max(2, maxPoints);
  for (let k = 0; k < n; k++) out.push(at(pos, range.first + Math.round((k * (range.len - 1)) / (n - 1))));
  return out;
}

/** Mean world position of an emitter's pixels (the label anchor), or null without positions. */
export function rangeCentroid(geom: PixelGeometry, range: EmitterRange): Vec3 | null {
  const pos = geom.pos;
  if (pos === null || range.len === 0 || range.first + range.len > geom.len) return null;
  let x = 0;
  let y = 0;
  let z = 0;
  for (let i = range.first; i < range.first + range.len; i++) {
    x += pos[i * 3] ?? 0;
    y += pos[i * 3 + 1] ?? 0;
    z += pos[i * 3 + 2] ?? 0;
  }
  return [x / range.len, y / range.len, z / range.len];
}

/**
 * Arrowheads along a projected path: one every `spacingPx` of screen length, each a
 * triangle (SVG `points`) pointing along the wire direction.
 */
export function arrowheads(px: readonly (readonly [number, number])[], spacingPx = 90, sizePx = 6): string[] {
  const out: string[] = [];
  let next = spacingPx / 2;
  let run = 0;
  for (let i = 1; i < px.length; i++) {
    const a = px[i - 1];
    const b = px[i];
    if (a === undefined || b === undefined) continue;
    const dx = b[0] - a[0];
    const dy = b[1] - a[1];
    const seg = Math.hypot(dx, dy);
    if (seg < 1e-6) continue;
    while (run + seg >= next) {
      const t = (next - run) / seg;
      const cx = a[0] + dx * t;
      const cy = a[1] + dy * t;
      const ux = dx / seg;
      const uy = dy / seg;
      const tip = [cx + ux * sizePx, cy + uy * sizePx];
      const l = [cx - ux * sizePx - uy * sizePx * 0.7, cy - uy * sizePx + ux * sizePx * 0.7];
      const r = [cx - ux * sizePx + uy * sizePx * 0.7, cy - uy * sizePx - ux * sizePx * 0.7];
      out.push([tip, l, r].map((p) => `${(p[0] ?? 0).toFixed(1)},${(p[1] ?? 0).toFixed(1)}`).join(' '));
      next += spacingPx;
    }
    run += seg;
  }
  return out;
}
