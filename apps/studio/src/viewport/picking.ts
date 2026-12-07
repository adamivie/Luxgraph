/**
 * CPU picking helpers (07 §10.1): a BVH over emitter bounds for hover and
 * marquee (screen-space rectangle → emitters whose projected bounds
 * intersect), lasso (point-in-polygon on projected centroids), and the
 * decimation-aware pixel index mapping (instance i ↔ pixel `first + i·d`).
 * GPU ID-buffer picking (exact pixel) lives in the backends.
 *
 * Owner: stage agent.
 */

import { type CameraMatrices } from './camera';
import { type LxpgEmitter } from './lxpg';
import { project } from './mat4';

export interface EmitterBounds {
  readonly min: Float32Array;
  readonly max: Float32Array;
}

interface Node {
  readonly min: Float32Array;
  readonly max: Float32Array;
  /** Leaf: emitter indices; inner: null. */
  readonly items: readonly number[] | null;
  readonly left: Node | null;
  readonly right: Node | null;
}

interface Rect {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

const LEAF = 4;
/** Pixels tested per emitter for hover/marquee refinement. */
const MAX_SAMPLES = 4096;
/** Hover tolerance in NDC units. */
const HOVER_NDC = 0.02;

/** Screen rect (NDC) of a box; the whole screen when any corner is behind the camera. */
function screenRect(min: Float32Array, max: Float32Array, m: Float32Array): Rect {
  const r: Rect = { x0: Infinity, y0: Infinity, x1: -Infinity, y1: -Infinity };
  for (let c = 0; c < 8; c += 1) {
    const p = project(
      m,
      c & 1 ? (max[0] ?? 0) : (min[0] ?? 0),
      c & 2 ? (max[1] ?? 0) : (min[1] ?? 0),
      c & 4 ? (max[2] ?? 0) : (min[2] ?? 0),
    );
    if (p === null) return { x0: -Infinity, y0: -Infinity, x1: Infinity, y1: Infinity };
    r.x0 = Math.min(r.x0, p[0]);
    r.y0 = Math.min(r.y0, p[1]);
    r.x1 = Math.max(r.x1, p[0]);
    r.y1 = Math.max(r.y1, p[1]);
  }
  return r;
}

function overlaps(a: Rect, b: Rect): boolean {
  return a.x0 <= b.x1 && a.x1 >= b.x0 && a.y0 <= b.y1 && a.y1 >= b.y0;
}

export class EmitterBvh {
  readonly bounds: readonly EmitterBounds[];
  private readonly root: Node | null;
  private readonly emitters: readonly LxpgEmitter[];
  private readonly pos: Float32Array;

  constructor(emitters: readonly LxpgEmitter[], pos: Float32Array) {
    this.emitters = emitters;
    this.pos = pos;
    const n = pos.length / 3;
    this.bounds = emitters.map((e) => {
      const min = new Float32Array([Infinity, Infinity, Infinity]);
      const max = new Float32Array([-Infinity, -Infinity, -Infinity]);
      const end = Math.min(n, e.first + e.len);
      for (let i = e.first; i < end; i += 1) {
        for (let k = 0; k < 3; k += 1) {
          const v = pos[i * 3 + k] ?? 0;
          if (!Number.isFinite(v)) continue;
          if (v < (min[k] ?? 0)) min[k] = v;
          if (v > (max[k] ?? 0)) max[k] = v;
        }
      }
      return { min, max };
    });
    const valid = this.bounds.flatMap((b, i) => (Number.isFinite(b.min[0] ?? NaN) ? [i] : []));
    this.root = valid.length === 0 ? null : this.build(valid);
  }

  private build(items: number[]): Node {
    const min = new Float32Array([Infinity, Infinity, Infinity]);
    const max = new Float32Array([-Infinity, -Infinity, -Infinity]);
    for (const i of items) {
      const b = this.bounds[i];
      if (b === undefined) continue;
      for (let k = 0; k < 3; k += 1) {
        min[k] = Math.min(min[k] ?? 0, b.min[k] ?? 0);
        max[k] = Math.max(max[k] ?? 0, b.max[k] ?? 0);
      }
    }
    if (items.length <= LEAF) return { min, max, items, left: null, right: null };
    const ext = [0, 1, 2].map((k) => (max[k] ?? 0) - (min[k] ?? 0));
    const axis = ext.indexOf(Math.max(...ext));
    const centre = (i: number): number => {
      const b = this.bounds[i];
      return b === undefined ? 0 : ((b.min[axis] ?? 0) + (b.max[axis] ?? 0)) / 2;
    };
    items.sort((a, b) => centre(a) - centre(b));
    const mid = items.length >> 1;
    return { min, max, items: null, left: this.build(items.slice(0, mid)), right: this.build(items.slice(mid)) };
  }

  /** Emitters whose projected bounds overlap `rect`. */
  private candidates(rect: Rect, m: Float32Array): number[] {
    const out: number[] = [];
    const stack: Node[] = this.root === null ? [] : [this.root];
    while (stack.length > 0) {
      const node = stack.pop();
      if (node === undefined || !overlaps(screenRect(node.min, node.max, m), rect)) continue;
      if (node.items !== null) {
        for (const i of node.items) {
          const b = this.bounds[i];
          if (b !== undefined && overlaps(screenRect(b.min, b.max, m), rect)) out.push(i);
        }
      } else {
        if (node.left !== null) stack.push(node.left);
        if (node.right !== null) stack.push(node.right);
      }
    }
    return out;
  }

  /** Calls `fn(ndcX, ndcY, ndcZ)` for (a sample of) the emitter's pixels; stops when it returns true. */
  private eachPixel(e: number, m: Float32Array, fn: (x: number, y: number, z: number) => boolean): boolean {
    const em = this.emitters[e];
    if (em === undefined) return false;
    const n = this.pos.length / 3;
    const end = Math.min(n, em.first + em.len);
    const step = Math.max(1, Math.ceil(em.len / MAX_SAMPLES));
    for (let i = em.first; i < end; i += step) {
      const p = project(m, this.pos[i * 3] ?? 0, this.pos[i * 3 + 1] ?? 0, this.pos[i * 3 + 2] ?? 0);
      if (p !== null && fn(p[0], p[1], p[2])) return true;
    }
    return false;
  }

  /** The emitter whose nearest pixel is closest to the cursor (within tolerance), front-most on ties. */
  readonly hover = (ndcX: number, ndcY: number, cam: CameraMatrices): number | null => {
    const t = HOVER_NDC;
    const rect = { x0: ndcX - t, y0: ndcY - t, x1: ndcX + t, y1: ndcY + t };
    let best: number | null = null;
    let bestD = Infinity;
    let bestZ = Infinity;
    for (const e of this.candidates(rect, cam.viewProj)) {
      this.eachPixel(e, cam.viewProj, (x, y, z) => {
        const d = Math.hypot(x - ndcX, y - ndcY);
        if (d <= t && (d < bestD - 1e-4 || (Math.abs(d - bestD) <= 1e-4 && z < bestZ))) {
          best = e;
          bestD = d;
          bestZ = z;
        }
        return false;
      });
    }
    return best;
  };

  /** Emitters with at least one pixel inside the NDC rectangle. */
  readonly marquee = (x0: number, y0: number, x1: number, y1: number, cam: CameraMatrices): Uint32Array => {
    const rect = { x0: Math.min(x0, x1), y0: Math.min(y0, y1), x1: Math.max(x0, x1), y1: Math.max(y0, y1) };
    const hits = this.candidates(rect, cam.viewProj).filter((e) =>
      this.eachPixel(e, cam.viewProj, (x, y) => x >= rect.x0 && x <= rect.x1 && y >= rect.y0 && y <= rect.y1),
    );
    return Uint32Array.from(hits.sort((a, b) => a - b));
  };

  /** Emitters whose projected centroid lies inside the NDC polygon (`[x0, y0, x1, y1, …]`). */
  readonly lasso = (polygonNdc: Float32Array, cam: CameraMatrices): Uint32Array => {
    const out: number[] = [];
    this.bounds.forEach((b, e) => {
      if (!Number.isFinite(b.min[0] ?? NaN)) return;
      const c = project(
        cam.viewProj,
        ((b.min[0] ?? 0) + (b.max[0] ?? 0)) / 2,
        ((b.min[1] ?? 0) + (b.max[1] ?? 0)) / 2,
        ((b.min[2] ?? 0) + (b.max[2] ?? 0)) / 2,
      );
      if (c !== null && pointInPolygon(c[0], c[1], polygonNdc)) out.push(e);
    });
    return Uint32Array.from(out);
  };
}

export function pointInPolygon(x: number, y: number, poly: Float32Array): boolean {
  let inside = false;
  const n = poly.length >> 1;
  for (let i = 0, j = n - 1; i < n; j = i, i += 1) {
    const xi = poly[i * 2] ?? 0;
    const yi = poly[i * 2 + 1] ?? 0;
    const xj = poly[j * 2] ?? 0;
    const yj = poly[j * 2 + 1] ?? 0;
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

/** Decimated instance `i` ↔ pixel index (`first + i·d`). */
export function instanceToPixel(instance: number, first: number, decimate: number): number {
  return first + instance * Math.max(1, decimate);
}
