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
  /** Background colour (linear 0…1 from the theme tokens). */
  readonly setBackground: (rgb: readonly [number, number, number]) => void;
  readonly dispose: () => void;
}

type Ctx2d = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D;

/** Glow downscale factor (the sprite is the ¼-res copy added back). */
const GLOW_SCALE = 4;

export function createRaster2d(canvas: OffscreenCanvas | HTMLCanvasElement, maxPoints: number): Raster2d {
  // Branch per canvas type so each `getContext` overload resolves to a 2D context.
  const ctx: Ctx2d | null = 'transferControlToOffscreen' in canvas ? canvas.getContext('2d') : canvas.getContext('2d');
  if (ctx === null) throw new Error('2D canvas unavailable');
  let geometry: PixelGeometry | null = null;
  let width = 1;
  let height = 1;
  let bins = new Int32Array(0);
  let accum = new Uint16Array(0);
  let image: ImageData | null = null;
  let bg: readonly [number, number, number] = [0, 0, 0];
  const glow = typeof OffscreenCanvas === 'undefined' ? null : new OffscreenCanvas(1, 1);
  const glowCtx = glow?.getContext('2d') ?? null;

  const rebin = (): void => {
    const g = geometry;
    const pos = g?.pos ?? null;
    if (g === null || pos === null) {
      bins = new Int32Array(0);
      return;
    }
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    for (let i = 0; i < g.len; i += 1) {
      const x = pos[i * 3] ?? 0;
      const y = pos[i * 3 + 1] ?? 0;
      if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
      x0 = Math.min(x0, x);
      x1 = Math.max(x1, x);
      y0 = Math.min(y0, y);
      y1 = Math.max(y1, y);
    }
    bins = new Int32Array(g.len).fill(-1);
    if (!Number.isFinite(x0)) return;
    const margin = 0.06;
    const sw = Math.max(1e-6, x1 - x0);
    const sh = Math.max(1e-6, y1 - y0);
    const k = Math.min((width * (1 - 2 * margin)) / sw, (height * (1 - 2 * margin)) / sh);
    const ox = (width - sw * k) / 2;
    const oy = (height - sh * k) / 2;
    for (let i = 0; i < g.len; i += 1) {
      const x = pos[i * 3] ?? NaN;
      const y = pos[i * 3 + 1] ?? NaN;
      if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
      const sx = Math.floor(ox + (x - x0) * k);
      const sy = Math.floor(height - (oy + (y - y0) * k));
      if (sx >= 0 && sx < width && sy >= 0 && sy < height) bins[i] = sy * width + sx;
    }
  };

  const toByte = (v: number): number => Math.round(Math.min(1, Math.max(0, v)) * 255);

  return {
    setGeometry: (g) => {
      geometry = g;
      rebin();
    },
    setBackground: (rgb) => {
      bg = rgb;
    },
    resize: (w, h, dpr) => {
      width = Math.max(1, Math.round(w * dpr));
      height = Math.max(1, Math.round(h * dpr));
      canvas.width = width;
      canvas.height = height;
      accum = new Uint16Array(width * height * 3);
      image = ctx.createImageData(width, height);
      if (glow !== null) {
        glow.width = Math.max(1, Math.round(width / GLOW_SCALE));
        glow.height = Math.max(1, Math.round(height / GLOW_SCALE));
      }
      rebin();
    },
    draw: (colours, first, count, decimate) => {
      if (image === null) return;
      const d = Math.max(1, decimate);
      const n = Math.min(count, Math.floor(colours.length / 3));
      const step = Math.max(1, Math.ceil(n / Math.max(1, maxPoints)));
      accum.fill(0);
      for (let k = 0; k < n; k += step) {
        const b = bins[first + k * d];
        if (b === undefined || b < 0) continue;
        const o = b * 3;
        accum[o] = (accum[o] ?? 0) + (colours[k * 3] ?? 0);
        accum[o + 1] = (accum[o + 1] ?? 0) + (colours[k * 3 + 1] ?? 0);
        accum[o + 2] = (accum[o + 2] ?? 0) + (colours[k * 3 + 2] ?? 0);
      }
      const px = image.data;
      const br = toByte(bg[0]);
      const bgG = toByte(bg[1]);
      const bb = toByte(bg[2]);
      for (let i = 0, o = 0; i < accum.length; i += 3, o += 4) {
        px[o] = Math.min(255, br + (accum[i] ?? 0));
        px[o + 1] = Math.min(255, bgG + (accum[i + 1] ?? 0));
        px[o + 2] = Math.min(255, bb + (accum[i + 2] ?? 0));
        px[o + 3] = 255;
      }
      ctx.putImageData(image, 0, 0);
      if (glow !== null && glowCtx !== null) {
        glowCtx.globalCompositeOperation = 'copy';
        glowCtx.imageSmoothingEnabled = true;
        glowCtx.drawImage(canvas, 0, 0, glow.width, glow.height);
        ctx.save();
        ctx.globalCompositeOperation = 'lighter';
        ctx.globalAlpha = 0.85;
        ctx.imageSmoothingEnabled = true;
        ctx.drawImage(glow, 0, 0, width, height);
        ctx.restore();
      }
    },
    dispose: () => {
      geometry = null;
      bins = new Int32Array(0);
      accum = new Uint16Array(0);
      image = null;
    },
  };
}
