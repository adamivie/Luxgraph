/**
 * Cameras (07 §9.1, §10.4): perspective and orthographic Front/Top/Side views
 * (03 §3 axes: right-handed, Y up, metres, +Z toward the audience; Front looks
 * along −Z), orbit/pan/zoom-to-cursor/fly, frame-all/frame-selection, eased
 * bookmark moves (200 ms). Pure math on `Float32Array` matrices (column-major,
 * WebGL/WebGPU clip conventions selected per backend).
 *
 * Owner: stage agent.
 */

import {
  add,
  cross,
  dot,
  invert,
  length,
  lerp3,
  lookAt,
  multiply,
  normalize,
  ortho,
  perspective,
  rotateAxis,
  scale,
  sub,
  unproject,
  type V3,
} from './mat4';

export type ViewKind = 'perspective' | 'front' | 'top' | 'side';

export interface CameraState {
  readonly kind: ViewKind;
  readonly eye: readonly [number, number, number];
  readonly target: readonly [number, number, number];
  readonly up: readonly [number, number, number];
  readonly fovDeg: number;
  /** Orthographic half height in metres (ortho views). */
  readonly orthoHalfHeightM: number;
}

export type DepthRange = 'neg_one_to_one' | 'zero_to_one';

export interface CameraMatrices {
  readonly view: Float32Array;
  readonly proj: Float32Array;
  readonly viewProj: Float32Array;
  readonly invViewProj: Float32Array;
}

export interface Aabb3 {
  readonly min: readonly [number, number, number];
  readonly max: readonly [number, number, number];
}

const DEG = Math.PI / 180;
const ORBIT_RAD_PER_PX = 0.005;
const MIN_PITCH_COS = 0.995;

function basis(cam: CameraState): { readonly f: V3; readonly r: V3; readonly u: V3; readonly dist: number } {
  const d = sub(cam.target, cam.eye);
  const dist = Math.max(length(d), 1e-6);
  const f = normalize(d);
  let r = normalize(cross(f, cam.up));
  if (length(r) === 0) r = [1, 0, 0];
  return { f, r, u: cross(r, f), dist };
}

export function isOrtho(kind: ViewKind): boolean {
  return kind !== 'perspective';
}

export function cameraMatrices(cam: CameraState, aspect: number, depth: DepthRange): CameraMatrices {
  const { dist } = basis(cam);
  const z01 = depth === 'zero_to_one';
  const a = aspect > 0 && Number.isFinite(aspect) ? aspect : 1;
  const view = lookAt(cam.eye, cam.target, cam.up);
  const near = Math.max(0.01, dist * 0.001);
  const far = dist * 50 + 500;
  const proj = isOrtho(cam.kind)
    ? ortho(cam.orthoHalfHeightM * a, cam.orthoHalfHeightM, near, far, z01)
    : perspective(Math.max(1, Math.min(170, cam.fovDeg)) * DEG, a, near, far, z01);
  const viewProj = multiply(proj, view);
  return { view, proj, viewProj, invViewProj: invert(viewProj) };
}

/** Orbits around the target (turntable: yaw about world Y, pitch about the right axis). Ortho views become perspective. */
export function orbit(cam: CameraState, dxPx: number, dyPx: number): CameraState {
  const { r } = basis(cam);
  let off = sub(cam.eye, cam.target);
  off = rotateAxis(off, [0, 1, 0], -dxPx * ORBIT_RAD_PER_PX);
  const yawR = rotateAxis(r, [0, 1, 0], -dxPx * ORBIT_RAD_PER_PX);
  const pitched = rotateAxis(off, normalize(yawR), -dyPx * ORBIT_RAD_PER_PX);
  const n = normalize(pitched);
  if (Math.abs(n[1]) < MIN_PITCH_COS) off = pitched;
  return { ...cam, kind: 'perspective', eye: add(cam.target, off), up: [0, 1, 0] };
}

function metresPerPixel(cam: CameraState, viewportH: number): number {
  const h = Math.max(1, viewportH);
  if (isOrtho(cam.kind)) return (2 * cam.orthoHalfHeightM) / h;
  return (2 * basis(cam).dist * Math.tan((cam.fovDeg * DEG) / 2)) / h;
}

export function pan(cam: CameraState, dxPx: number, dyPx: number, viewportH: number): CameraState {
  const { r, u } = basis(cam);
  const k = metresPerPixel(cam, viewportH);
  const delta = add(scale(r, -dxPx * k), scale(u, dyPx * k));
  return { ...cam, eye: add(cam.eye, delta), target: add(cam.target, delta) };
}

/** Zooms toward the point under the cursor (NDC `x, y`). Positive `wheelDelta` zooms out. */
export function zoomAt(cam: CameraState, wheelDelta: number, ndcX: number, ndcY: number, aspect = 16 / 9): CameraState {
  const factor = Math.min(4, Math.max(0.25, Math.exp(wheelDelta * 0.0015)));
  const { r, u, f, dist } = basis(cam);
  if (isOrtho(cam.kind)) {
    const half = Math.min(1e5, Math.max(0.005, cam.orthoHalfHeightM * factor));
    const actual = half / cam.orthoHalfHeightM;
    const off = add(scale(r, ndcX * cam.orthoHalfHeightM * aspect), scale(u, ndcY * cam.orthoHalfHeightM));
    const shift = scale(off, 1 - actual);
    return { ...cam, orthoHalfHeightM: half, eye: add(cam.eye, shift), target: add(cam.target, shift) };
  }
  const t = Math.tan((cam.fovDeg * DEG) / 2);
  // Point under the cursor on the target plane.
  const p = add(cam.target, add(scale(r, ndcX * t * aspect * dist), scale(u, ndcY * t * dist)));
  const minDist = 0.05;
  const k = dist * factor < minDist ? minDist / dist : factor;
  const eye = add(p, scale(sub(cam.eye, p), k));
  const target = add(p, scale(sub(cam.target, p), k));
  return { ...cam, eye, target: dot(sub(target, eye), f) > 0 ? target : add(eye, f) };
}

function boundsInfo(b: Aabb3): { readonly c: V3; readonly half: V3; readonly radius: number } {
  const c: V3 = [(b.min[0] + b.max[0]) / 2, (b.min[1] + b.max[1]) / 2, (b.min[2] + b.max[2]) / 2];
  const half: V3 = [
    Math.max(0.05, (b.max[0] - b.min[0]) / 2),
    Math.max(0.05, (b.max[1] - b.min[1]) / 2),
    Math.max(0.05, (b.max[2] - b.min[2]) / 2),
  ];
  return { c, half, radius: length(half) };
}

/** Frames `bounds`, keeping the view direction (10 % margin). */
export function frameBounds(cam: CameraState, bounds: Aabb3, aspect: number): CameraState {
  const { f, r, u } = basis(cam);
  const { c, half, radius } = boundsInfo(bounds);
  const a = aspect > 0 ? aspect : 1;
  if (isOrtho(cam.kind)) {
    const extent = (axis: V3): number =>
      Math.abs(axis[0]) * half[0] + Math.abs(axis[1]) * half[1] + Math.abs(axis[2]) * half[2];
    const halfH = Math.max(extent(u), extent(r) / a) * 1.1;
    return { ...cam, target: c, eye: sub(c, scale(f, radius * 4 + 1)), orthoHalfHeightM: halfH };
  }
  const halfFov = (cam.fovDeg * DEG) / 2;
  const fitFov = Math.min(halfFov, Math.atan(Math.tan(halfFov) * a));
  const dist = (radius / Math.sin(fitFov)) * 1.1;
  return { ...cam, target: c, eye: sub(c, scale(f, dist)) };
}

const PRESET_DIR: Readonly<Record<ViewKind, { readonly toEye: V3; readonly up: V3 }>> = {
  // 03 §3: +Z toward the audience, so Front looks along −Z.
  front: { toEye: [0, 0, 1], up: [0, 1, 0] },
  top: { toEye: [0, 1, 0], up: [0, 0, -1] },
  side: { toEye: [1, 0, 0], up: [0, 1, 0] },
  perspective: { toEye: normalize([0.55, 0.4, 1]), up: [0, 1, 0] },
};

export function presetView(kind: ViewKind, bounds: Aabb3, aspect: number): CameraState {
  const { c } = boundsInfo(bounds);
  const d = PRESET_DIR[kind];
  const start: CameraState = {
    kind,
    eye: add(c, d.toEye),
    target: c,
    up: d.up,
    fovDeg: 45,
    orthoHalfHeightM: 1,
  };
  return frameBounds(start, bounds, aspect);
}

/** `cubic-bezier(0.2, 0, 0, 1)` — `motion.easing.standard`. */
export function easeStandard(t: number): number {
  const x = Math.min(1, Math.max(0, t));
  const [x1, y1, x2, y2] = [0.2, 0, 0, 1];
  const bez = (p1: number, p2: number, s: number): number =>
    3 * (1 - s) * (1 - s) * s * p1 + 3 * (1 - s) * s * s * p2 + s * s * s;
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 24; i += 1) {
    const mid = (lo + hi) / 2;
    if (bez(x1, x2, mid) < x) lo = mid;
    else hi = mid;
  }
  return bez(y1, y2, (lo + hi) / 2);
}

/** Eased interpolation between two cameras (`motion.easing.standard`, t ∈ [0, 1]). */
export function lerpCamera(a: CameraState, b: CameraState, t: number): CameraState {
  if (t <= 0) return a;
  if (t >= 1) return b;
  const e = easeStandard(t);
  return {
    kind: b.kind,
    eye: lerp3(a.eye, b.eye, e),
    target: lerp3(a.target, b.target, e),
    up: normalize(lerp3(a.up, b.up, e)),
    fovDeg: a.fovDeg + (b.fovDeg - a.fovDeg) * e,
    orthoHalfHeightM: a.orthoHalfHeightM + (b.orthoHalfHeightM - a.orthoHalfHeightM) * e,
  };
}

/** World ray through NDC `(x, y)`: origin on the near plane and unit direction. */
export function rayAt(
  m: CameraMatrices,
  ndcX: number,
  ndcY: number,
  depth: DepthRange,
): { readonly origin: V3; readonly dir: V3 } {
  const near = unproject(m.invViewProj, ndcX, ndcY, depth === 'zero_to_one' ? 0 : -1);
  const far = unproject(m.invViewProj, ndcX, ndcY, 1);
  return { origin: near, dir: normalize(sub(far, near)) };
}

/** The default camera before any geometry is known (a 3/4 view of a 10 m stage). */
export const DEFAULT_CAMERA: CameraState = {
  kind: 'perspective',
  eye: [5.5, 4, 10],
  target: [0, 1, 0],
  up: [0, 1, 0],
  fovDeg: 45,
  orthoHalfHeightM: 3,
};
