/**
 * 2D preview (07 §10.7): orthographic front-view raster of the decimated pixel
 * stream for the PiP on tier-0/1 devices, the tablet build and the context-
 * loss fallback. Projected positions are cached into screen bins once per
 * geometry/camera change (max 300 k points); each frame accumulates colours
 * additively and stamps a precomputed glow sprite. Same colour modes.
 *
 * Owner: stage agent.
 */

import { type PixelGeometry } from './lxpg';

export interface Raster2d {
  readonly setGeometry: (geometry: PixelGeometry) => void;
  readonly draw: (colours: Uint8Array, first: number, count: number, decimate: number) => void;
  readonly resize: (width: number, height: number, dpr: number) => void;
  readonly dispose: () => void;
}

export function createRaster2d(_canvas: OffscreenCanvas | HTMLCanvasElement, _maxPoints: number): Raster2d {
  throw new Error('owner: stage agent');
}
