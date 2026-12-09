/**
 * When the bulb pass may draw point sprites instead of instanced quads
 * (webgl2 backend). A sprite is the same screen-aligned square as the quad
 * (same centre, same half-size, the same UV at every fragment centre), drawn
 * with one vertex instead of four: the per-bulb vertex work (table fetches,
 * transform, sRGB decode, projection) runs once per bulb, not four times.
 *
 * Two limits keep the output identical to the quad path:
 * - `ALIASED_POINT_SIZE_RANGE`: a sprite larger than the device maximum would
 *   be clamped. The largest sprite this frame is bounded on the CPU from the
 *   nearest clip w of any bulb (per-emitter boxes, through their transforms);
 *   when the bound exceeds the limit, or a box reaches behind the camera, the
 *   frame uses quads.
 * - Point clipping: a point whose centre is outside the clip volume may be
 *   dropped entirely, where a quad would still show its edge. The sprite draw
 *   therefore uses a viewport enlarged by a guard band at least as wide as the
 *   largest sprite radius, with clip x/y scaled so every bulb lands on the
 *   same framebuffer pixels; the clip volume then covers every sprite that
 *   touches the framebuffer.
 *
 * Owner: stage agent.
 */

/** Per-emitter local bounds: 6 floats (min xyz, max xyz) per emitter id; empty boxes are ±Infinity. */
export function emitterBoxes(
  pos: Float32Array | null,
  emitter: Uint32Array | null,
  len: number,
  emitters: number,
): Float32Array {
  const n = Math.max(1, emitters);
  const boxes = new Float32Array(n * 6);
  for (let e = 0; e < n; e += 1) {
    boxes.fill(Infinity, e * 6, e * 6 + 3);
    boxes.fill(-Infinity, e * 6 + 3, e * 6 + 6);
  }
  if (pos === null) return boxes;
  for (let i = 0; i < len; i += 1) {
    const x = pos[i * 3] ?? Number.NaN;
    const y = pos[i * 3 + 1] ?? Number.NaN;
    const z = pos[i * 3 + 2] ?? Number.NaN;
    // The shader skips a bulb with any NaN coordinate.
    if (Number.isNaN(x) || Number.isNaN(y) || Number.isNaN(z)) continue;
    const e = Math.min(n - 1, emitter?.[i] ?? 0);
    const b = e * 6;
    if (x < (boxes[b] ?? 0)) boxes[b] = x;
    if (y < (boxes[b + 1] ?? 0)) boxes[b + 1] = y;
    if (z < (boxes[b + 2] ?? 0)) boxes[b + 2] = z;
    if (x > (boxes[b + 3] ?? 0)) boxes[b + 3] = x;
    if (y > (boxes[b + 4] ?? 0)) boxes[b + 4] = y;
    if (z > (boxes[b + 5] ?? 0)) boxes[b + 5] = z;
  }
  return boxes;
}

/** Union of all boxes (6 floats). */
export function unionBox(boxes: Float32Array): Float32Array {
  const u = new Float32Array([Infinity, Infinity, Infinity, -Infinity, -Infinity, -Infinity]);
  for (let b = 0; b + 6 <= boxes.length; b += 6)
    for (let k = 0; k < 3; k += 1) {
      u[k] = Math.min(u[k] ?? 0, boxes[b + k] ?? 0);
      u[k + 3] = Math.max(u[k + 3] ?? 0, boxes[b + 3 + k] ?? 0);
    }
  return u;
}

/**
 * Smallest clip w over a box (`boxes[at..at+6]`) mapped by `model` (column-major 4×4, null =
 * identity) and `viewProj`. w is affine in the local position, so its minimum over the box is
 * the per-axis minimum of each term. Infinity for an empty box.
 */
export function minClipW(
  viewProj: ArrayLike<number>,
  boxes: Float32Array,
  at: number,
  model: ArrayLike<number> | null,
): number {
  const lo0 = boxes[at] ?? Infinity;
  if (!(lo0 <= (boxes[at + 3] ?? -Infinity))) return Infinity;
  // Row 3 of viewProj (column-major: elements 3, 7, 11, 15).
  const r = [viewProj[3] ?? 0, viewProj[7] ?? 0, viewProj[11] ?? 0, viewProj[15] ?? 0];
  // c = r · model: w = c0 x + c1 y + c2 z + c3.
  const c =
    model === null
      ? r
      : [0, 1, 2, 3].map(
          (col) =>
            (r[0] ?? 0) * (model[col * 4] ?? 0) +
            (r[1] ?? 0) * (model[col * 4 + 1] ?? 0) +
            (r[2] ?? 0) * (model[col * 4 + 2] ?? 0) +
            (r[3] ?? 0) * (model[col * 4 + 3] ?? 0),
        );
  let w = c[3] ?? 0;
  for (let k = 0; k < 3; k += 1) {
    const ck = c[k] ?? 0;
    w += Math.min(ck * (boxes[at + k] ?? 0), ck * (boxes[at + 3 + k] ?? 0));
  }
  return w;
}

export interface SpriteFrame {
  /** Viewport guard band in pixels (each side). */
  readonly guard: number;
  /** Clip x/y scale that keeps every bulb on the same framebuffer pixel inside the enlarged viewport. */
  readonly scaleX: number;
  readonly scaleY: number;
}

export interface SpriteLimits {
  /** `ALIASED_POINT_SIZE_RANGE[1]`. */
  readonly maxPointSize: number;
  /** `MAX_VIEWPORT_DIMS`. */
  readonly maxViewport: readonly [number, number];
}

/**
 * Whether this frame's bulbs can be sprites, and the guard band to use. `worldR` is the bulb's
 * world radius as the shader computes it (`bulb_m · 0.5 · scale · sqrt(decimation)`), `halo`
 * the quad's size in bulb radii (2.6, or 1 for the pick pass), `minPx` the shader's minimum
 * radius in pixels. `minW` is a lower bound of every bulb's clip w (`minClipW`), ignored for an
 * orthographic camera (the radius is then the same everywhere).
 */
export function spriteFrame(
  limits: SpriteLimits,
  width: number,
  height: number,
  proj11: number,
  ortho: boolean,
  worldR: number,
  halo: number,
  minPx: number,
  minW: number,
): SpriteFrame | null {
  let trueR: number;
  if (ortho) trueR = worldR * proj11 * 0.5 * height;
  else {
    if (!(minW > 1e-4)) return null;
    trueR = (worldR * proj11 * 0.5 * height) / minW;
  }
  if (!Number.isFinite(trueR)) return null;
  // Margin for the float rounding between this bound and the shader.
  const quad = Math.max(trueR, minPx) * halo * 1.01 + 0.5;
  if (2 * quad > limits.maxPointSize) return null;
  const guard = Math.ceil(quad) + 1;
  const vw = width + 2 * guard;
  const vh = height + 2 * guard;
  if (vw > limits.maxViewport[0] || vh > limits.maxViewport[1]) return null;
  return { guard, scaleX: width / vw, scaleY: height / vh };
}

/** sRGB → linear of every code 0..=max (`max` 31, 63 or 255), padded to whole vec4s. */
export function srgbTable(max: number): Float32Array {
  const t = new Float32Array(Math.ceil((max + 1) / 4) * 4);
  for (let i = 0; i <= max; i += 1) {
    const c = i / max;
    t[i] = c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
  }
  return t;
}
