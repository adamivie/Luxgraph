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

export interface EmitterBounds {
  readonly min: Float32Array;
  readonly max: Float32Array;
}

export class EmitterBvh {
  constructor(_emitters: readonly LxpgEmitter[], _pos: Float32Array) {
    throw new Error('owner: stage agent');
  }

  readonly hover = (_ndcX: number, _ndcY: number, _cam: CameraMatrices): number | null => {
    throw new Error('owner: stage agent');
  };

  readonly marquee = (_x0: number, _y0: number, _x1: number, _y1: number, _cam: CameraMatrices): Uint32Array => {
    throw new Error('owner: stage agent');
  };

  readonly lasso = (_polygonNdc: Float32Array, _cam: CameraMatrices): Uint32Array => {
    throw new Error('owner: stage agent');
  };
}
