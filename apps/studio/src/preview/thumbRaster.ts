/**
 * Clip thumbnails (07 §12.3): a decimated `pixels` stream of one track (tap 2)
 * rasterized into a small front-view image. The front-view projection of each
 * pixel is computed once per geometry version into a bin table (pixel index →
 * image cell, −1 off-image); each frame is one pass over the decimated pixels
 * (additive accumulation per cell) plus the bloom of the 2D preview (07 §10.7,
 * VD-5): a ¼-resolution box-filtered copy added back, bilinearly upsampled.
 *
 * Pure array code: runs in the decode worker, unit-tested in node.
 */

import { PixelFormat } from './lxb1';

/** Thumbnail size of a clip tile (07 §12.3: 160 × 90 front view). */
export const THUMB_WIDTH = 160;
export const THUMB_HEIGHT = 90;
/** Glow downscale (the same as the 2D preview raster). */
const GLOW_SCALE = 4;
/** Strength of the added bloom (2D preview: 0.85). */
const GLOW_GAIN = 0.85;
const MARGIN = 0.06;

/**
 * Front-view bins: x/y of each pixel position (`pos` = xyz × len, metres)
 * fitted into `width × height` with a 6 % margin, y up. Non-finite positions
 * and pixels outside the image get −1.
 */
export function thumbBins(pos: Float32Array, len: number, width: number, height: number): Int32Array {
  const bins = new Int32Array(len).fill(-1);
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (let i = 0; i < len; i += 1) {
    const x = pos[i * 3] ?? Number.NaN;
    const y = pos[i * 3 + 1] ?? Number.NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  }
  if (!Number.isFinite(x0)) return bins;
  const sw = Math.max(1e-6, x1 - x0);
  const sh = Math.max(1e-6, y1 - y0);
  const k = Math.min((width * (1 - 2 * MARGIN)) / sw, (height * (1 - 2 * MARGIN)) / sh);
  const ox = (width - sw * k) / 2;
  const oy = (height - sh * k) / 2;
  for (let i = 0; i < len; i += 1) {
    const x = pos[i * 3] ?? Number.NaN;
    const y = pos[i * 3 + 1] ?? Number.NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    const sx = Math.floor(ox + (x - x0) * k);
    const sy = Math.floor(height - 1 - (oy + (y - y0) * k));
    if (sx >= 0 && sx < width && sy >= 0 && sy < height) bins[i] = sy * width + sx;
  }
  return bins;
}

/** IEEE half → float (rgb16f pixels are linear half floats). */
function halfToFloat(h: number): number {
  const s = h & 0x8000 ? -1 : 1;
  const e = (h >> 10) & 0x1f;
  const f = h & 0x3ff;
  if (e === 0) return s * 2 ** -14 * (f / 1024);
  if (e === 31) return f === 0 ? s * Infinity : Number.NaN;
  return s * 2 ** (e - 15) * (1 + f / 1024);
}

/** Linear 0…1 → sRGB byte (rgb16f is linear; the other formats are already sRGB-encoded bytes). */
function linearToByte(v: number): number {
  if (!(v > 0)) return 0;
  const c = v >= 1 ? 1 : v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055;
  return Math.round(c * 255);
}

/** Reusable buffers of one thumbnail stream. */
export interface ThumbScratch {
  accum: Uint16Array;
  glow: Float32Array;
}

export function createThumbScratch(width: number, height: number): ThumbScratch {
  const gw = Math.max(1, Math.ceil(width / GLOW_SCALE));
  const gh = Math.max(1, Math.ceil(height / GLOW_SCALE));
  return { accum: new Uint16Array(width * height * 3), glow: new Float32Array(gw * gh * 3) };
}

/**
 * Rasterizes one decoded frame into `out` (RGBA8, `width × height`, opaque
 * black background). `pixels` holds `count` pixels in `format`, pixel `k`
 * being PixelTable index `first + k × decimate`. Returns the number of pixels
 * that landed on the image.
 */
export function rasterThumb(
  pixels: Uint8Array,
  format: number,
  first: number,
  count: number,
  decimate: number,
  bins: Int32Array,
  width: number,
  height: number,
  out: Uint8Array | Uint8ClampedArray,
  scratch: ThumbScratch,
): number {
  const { accum, glow } = scratch;
  accum.fill(0);
  const d = Math.max(1, decimate);
  let landed = 0;
  const view = new DataView(pixels.buffer, pixels.byteOffset, pixels.byteLength);
  for (let k = 0; k < count; k += 1) {
    const b = bins[first + k * d];
    if (b === undefined || b < 0) continue;
    let r: number;
    let g: number;
    let bl: number;
    switch (format) {
      case PixelFormat.rgb565: {
        if (k * 2 + 1 >= pixels.length) return landed;
        const v = view.getUint16(k * 2, true);
        r = ((v >> 11) & 0x1f) * (255 / 31);
        g = ((v >> 5) & 0x3f) * (255 / 63);
        bl = (v & 0x1f) * (255 / 31);
        break;
      }
      case PixelFormat.rgbw8: {
        if (k * 4 + 3 >= pixels.length) return landed;
        const w = pixels[k * 4 + 3] ?? 0;
        r = (pixels[k * 4] ?? 0) + w;
        g = (pixels[k * 4 + 1] ?? 0) + w;
        bl = (pixels[k * 4 + 2] ?? 0) + w;
        break;
      }
      case PixelFormat.rgb16f: {
        if (k * 6 + 5 >= pixels.length) return landed;
        r = linearToByte(halfToFloat(view.getUint16(k * 6, true)));
        g = linearToByte(halfToFloat(view.getUint16(k * 6 + 2, true)));
        bl = linearToByte(halfToFloat(view.getUint16(k * 6 + 4, true)));
        break;
      }
      default: {
        if (k * 3 + 2 >= pixels.length) return landed;
        r = pixels[k * 3] ?? 0;
        g = pixels[k * 3 + 1] ?? 0;
        bl = pixels[k * 3 + 2] ?? 0;
      }
    }
    const o = b * 3;
    accum[o] = Math.min(65535, (accum[o] ?? 0) + r);
    accum[o + 1] = Math.min(65535, (accum[o + 1] ?? 0) + g);
    accum[o + 2] = Math.min(65535, (accum[o + 2] ?? 0) + bl);
    landed += 1;
  }

  // Bloom: box-filter into the ¼-res glow buffer, add back bilinearly (07 §10.7).
  const gw = Math.max(1, Math.ceil(width / GLOW_SCALE));
  const gh = Math.max(1, Math.ceil(height / GLOW_SCALE));
  glow.fill(0);
  const norm = 1 / (GLOW_SCALE * GLOW_SCALE);
  for (let y = 0; y < height; y += 1) {
    const gy = Math.floor(y / GLOW_SCALE);
    for (let x = 0; x < width; x += 1) {
      const i = (y * width + x) * 3;
      const gi = (gy * gw + Math.floor(x / GLOW_SCALE)) * 3;
      glow[gi] = (glow[gi] ?? 0) + Math.min(255, accum[i] ?? 0) * norm;
      glow[gi + 1] = (glow[gi + 1] ?? 0) + Math.min(255, accum[i + 1] ?? 0) * norm;
      glow[gi + 2] = (glow[gi + 2] ?? 0) + Math.min(255, accum[i + 2] ?? 0) * norm;
    }
  }
  const sample = (gx: number, gy: number, c: number): number => {
    const x = Math.min(gw - 1, Math.max(0, gx));
    const y = Math.min(gh - 1, Math.max(0, gy));
    return glow[(y * gw + x) * 3 + c] ?? 0;
  };
  for (let y = 0; y < height; y += 1) {
    const fy = (y + 0.5) / GLOW_SCALE - 0.5;
    const y0 = Math.floor(fy);
    const ty = fy - y0;
    for (let x = 0; x < width; x += 1) {
      const fx = (x + 0.5) / GLOW_SCALE - 0.5;
      const x0 = Math.floor(fx);
      const tx = fx - x0;
      const i = (y * width + x) * 3;
      const o = (y * width + x) * 4;
      for (let c = 0; c < 3; c += 1) {
        const top = sample(x0, y0, c) * (1 - tx) + sample(x0 + 1, y0, c) * tx;
        const bottom = sample(x0, y0 + 1, c) * (1 - tx) + sample(x0 + 1, y0 + 1, c) * tx;
        const bloom = (top * (1 - ty) + bottom * ty) * GLOW_GAIN;
        out[o + c] = Math.min(255, Math.round((accum[i + c] ?? 0) + bloom));
      }
      out[o + 3] = 255;
    }
  }
  return landed;
}
