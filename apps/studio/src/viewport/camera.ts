/**
 * Cameras (07 §9.1, §10.4): perspective and orthographic Front/Top/Side views
 * (03 §3 axes: right-handed, Y up, metres, +Z toward the audience; Front looks
 * along −Z), orbit/pan/zoom-to-cursor/fly, frame-all/frame-selection, eased
 * bookmark moves (200 ms). Pure math on `Float32Array` matrices (column-major,
 * WebGL/WebGPU clip conventions selected per backend).
 *
 * Owner: stage agent.
 */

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

export function cameraMatrices(_cam: CameraState, _aspect: number, _depth: DepthRange): CameraMatrices {
  throw new Error('owner: stage agent');
}

export function orbit(_cam: CameraState, _dxPx: number, _dyPx: number): CameraState {
  throw new Error('owner: stage agent');
}

export function pan(_cam: CameraState, _dxPx: number, _dyPx: number, _viewportH: number): CameraState {
  throw new Error('owner: stage agent');
}

/** Zooms toward the point under the cursor (NDC `x, y`). */
export function zoomAt(_cam: CameraState, _wheelDelta: number, _ndcX: number, _ndcY: number): CameraState {
  throw new Error('owner: stage agent');
}

export function frameBounds(_cam: CameraState, _bounds: Aabb3, _aspect: number): CameraState {
  throw new Error('owner: stage agent');
}

export function presetView(_kind: ViewKind, _bounds: Aabb3, _aspect: number): CameraState {
  throw new Error('owner: stage agent');
}

/** Eased interpolation between two cameras (`motion.easing.standard`, t ∈ [0, 1]). */
export function lerpCamera(_a: CameraState, _b: CameraState, _t: number): CameraState {
  throw new Error('owner: stage agent');
}
