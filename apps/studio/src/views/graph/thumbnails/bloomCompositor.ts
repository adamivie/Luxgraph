/**
 * Thumbnail bloom (07 §7.10, VD-5 for node thumbnails): one shared WebGL2
 * context per editor (OffscreenCanvas when available) applies the 2-level
 * bloom — threshold 0.8 display-referred luminance, radius 4/10 px at
 * thumbnail size, intensity 0.6 — to each decoded tap image and returns an
 * `ImageBitmap` the node's `<canvas>` (bitmaprenderer) shows. Low-FX uses the
 * 1-level pass; no WebGL2 → the un-bloomed bitmap (recorded, VD-5 then runs
 * only where WebGL2 exists). Budget ≤ 0.3 ms GPU per update.
 *
 * Owner: panels agent.
 */

import { type TapImage } from './imageFrame';

export interface BloomSettings {
  readonly threshold: number;
  readonly radiiPx: readonly [number, number];
  readonly intensity: number;
  readonly levels: 1 | 2;
}

/** 07 §7.10 constants. */
export const THUMBNAIL_BLOOM: BloomSettings = { threshold: 0.8, radiiPx: [4, 10], intensity: 0.6, levels: 2 };

export interface BloomCompositor {
  /** Blooms an RGBA8 tap image (scalar taps are drawn by the swatch/sparkline instead). */
  readonly bloom: (image: Extract<TapImage, { kind: 'rgba8' }>, settings: BloomSettings) => Promise<ImageBitmap>;
  readonly supported: boolean;
  readonly dispose: () => void;
}

export function createBloomCompositor(): BloomCompositor {
  throw new Error('owner: panels agent');
}
