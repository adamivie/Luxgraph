/**
 * WebGL2 renderer backend (reference backend for goldens and SwiftShader CI;
 * docs/dev/M1c-frontend.md §3.2). Needs `EXT_color_buffer_float` for the
 * `RGBA16F` HDR target; without it bloom runs on an `RGBA8` target with the
 * exposure pre-applied (low-FX look, flagged in stats).
 *
 * Owner: stage agent.
 */

import { type BackendFactory } from './types';

export const createWebgl2Backend: BackendFactory = (_canvas) => {
  throw new Error('owner: stage agent');
};
