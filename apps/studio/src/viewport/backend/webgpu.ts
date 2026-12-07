/**
 * WebGPU renderer backend (preferred when `navigator.gpu` yields an adapter in
 * the worker; docs/dev/M1c-frontend.md §3.2). Same passes and the same scene
 * contract as the WebGL2 backend; WGSL shaders live next to this file. Pixel
 * parity with WebGL2 is asserted where both are available (§6.4).
 *
 * Owner: stage agent.
 */

import { type BackendFactory } from './types';

export const createWebgpuBackend: BackendFactory = (_canvas) => {
  throw new Error('owner: stage agent');
};
