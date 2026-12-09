/**
 * Clip thumbnails (07 §12.3): a decimated `pixels` stream of one track (tap 2)
 * rasterized into a small front-view image.
 *
 * - **Geometry** (once per geometry version, main thread): the front-view
 *   position of every pixel in stage units, and the typical spacing between
 *   neighbouring pixels (`thumbGeometry`).
 * - **Framing** (per frame, decode worker): the image frames the bounds of the
 *   track's *lit* pixels over the last 500 ms, eased, never smaller than 10 %
 *   of the stage, so a track scoped to part of the stage (a projector on one
 *   matrix) fills its tile instead of drawing a small dot cluster (C1 polish;
 *   A2 verification §5.1). With nothing lit it frames the whole stage.
 * - **Splat**: each pixel is drawn as a soft disc whose radius follows the
 *   pixel spacing at the current zoom, so sparse pixels read as light, not as
 *   specks; then the bloom of the 2D preview (07 §10.7, VD-5): a ¼-resolution
 *   box-filtered copy added back, bilinearly upsampled.
 *
 * Pure array code with preallocated scratch: runs in the decode worker,
 * unit-tested in node.
 */

import { PixelFormat } from './lxb1';

/** Thumbnail size of a clip tile (07 §12.3: 160 × 90 front view). */
export const THUMB_WIDTH = 160;
export const THUMB_HEIGHT = 90;
/** Glow downscale (the same as the 2D preview raster). */
const GLOW_SCALE = 4;
/** Strength of the added bloom (2D preview: 0.85). */
const GLOW_GAIN = 0.85;
/** A pixel counts as lit above this channel value (of 255). */
export const LIT_THRESHOLD = 12;
/** Lit bounds are the union over this window. */
export const FIT_WINDOW_MS = 500;
/** Easing time constant of the framing. */
const FIT_TAU_MS = 180;
/** The framed window is never smaller than this fraction of the stage. */
export const MIN_FIT_FRACTION = 0.1;
/** Space kept around the lit bounds (fraction of their size). */
const FIT_PADDING = 0.12;
/** Splat radius as a fraction of the on-image pixel spacing, and its limits in image cells. */
const SPLAT_SPACING = 0.65;
const SPLAT_MIN = 0.75;
const SPLAT_MAX = 5;
/** Ring size of the lit-bounds history (15 Hz × 500 ms ≈ 8 frames; room for faster streams). */
const HISTORY = 32;

/** Front-view layout of a pixel table (stage units: the larger stage side is 1). */
export interface ThumbGeometry {
  /** u, v per PixelTable index (y up); NaN for pixels without a finite position. */
  readonly uv: Float32Array;
  /** Stage size in stage units (the larger is 1). */
  readonly extentU: number;
  readonly extentV: number;
  /** Typical distance between neighbouring pixels, in stage units. */
  readonly spacing: number;
}

/**
 * Front-view layout from LXPG positions (`pos` = xyz × len, metres): x/y
 * normalised so the larger side of the stage's bounds is 1.
 */
export function thumbGeometry(pos: Float32Array, len: number): ThumbGeometry {
  const uv = new Float32Array(len * 2).fill(Number.NaN);
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  let finite = 0;
  for (let i = 0; i < len; i += 1) {
    const x = pos[i * 3] ?? Number.NaN;
    const y = pos[i * 3 + 1] ?? Number.NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    finite += 1;
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  }
  if (finite === 0) return { uv, extentU: 1, extentV: 1, spacing: 1 };
  const size = Math.max(1e-6, x1 - x0, y1 - y0);
  for (let i = 0; i < len; i += 1) {
    const x = pos[i * 3] ?? Number.NaN;
    const y = pos[i * 3 + 1] ?? Number.NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
    uv[i * 2] = (x - x0) / size;
    uv[i * 2 + 1] = (y - y0) / size;
  }
  const extentU = Math.max(1e-6, (x1 - x0) / size);
  const extentV = Math.max(1e-6, (y1 - y0) / size);
  // Spacing: a grid fills its area (√(area / n)); a line spreads along its length (length / n).
  const spacing = Math.max(Math.sqrt((extentU * extentV) / finite), Math.max(extentU, extentV) / finite);
  return { uv, extentU, extentV, spacing };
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

/** The framed window of one thumbnail stream (centre and half sizes, stage units), eased between frames. */
export interface ThumbView {
  cx: number;
  cy: number;
  hw: number;
  hh: number;
  /** False until the first frame (which snaps instead of easing). */
  placed: boolean;
  lastMs: number;
  /** Lit pixels (any channel above {@link LIT_THRESHOLD}) of the last rasterized frame. */
  lastLit: number;
  /** Ring of `[t, u0, v0, u1, v1]` lit bounds (u0 = NaN: nothing lit). */
  readonly history: Float64Array;
  head: number;
}

/** Reusable buffers of one thumbnail stream. */
export interface ThumbScratch {
  accum: Float32Array;
  glow: Float32Array;
  /** Decoded colours of the current frame (grows with the frame, never per frame). */
  rgb: Float32Array;
  readonly view: ThumbView;
}

export function createThumbView(): ThumbView {
  return {
    cx: 0,
    cy: 0,
    hw: 0,
    hh: 0,
    placed: false,
    lastMs: 0,
    lastLit: 0,
    history: new Float64Array(HISTORY * 5).fill(Number.NaN),
    head: 0,
  };
}

/** Forgets the framing (a stream that reopened or switched tracks starts from its first frame). */
export function resetThumbView(view: ThumbView): void {
  view.placed = false;
  view.lastLit = 0;
  view.history.fill(Number.NaN);
  view.head = 0;
}

export function createThumbScratch(width: number, height: number): ThumbScratch {
  const gw = Math.max(1, Math.ceil(width / GLOW_SCALE));
  const gh = Math.max(1, Math.ceil(height / GLOW_SCALE));
  return {
    accum: new Float32Array(width * height * 3),
    glow: new Float32Array(gw * gh * 3),
    rgb: new Float32Array(0),
    view: createThumbView(),
  };
}

/** Decodes pixel `k` of a frame into `rgb[k*3…]` (0…255 per channel; RGBW adds W). False past the data. */
function decodePixel(pixels: Uint8Array, view: DataView, format: number, k: number, rgb: Float32Array): boolean {
  const o = k * 3;
  switch (format) {
    case PixelFormat.rgb565: {
      if (k * 2 + 1 >= pixels.length) return false;
      const v = view.getUint16(k * 2, true);
      rgb[o] = ((v >> 11) & 0x1f) * (255 / 31);
      rgb[o + 1] = ((v >> 5) & 0x3f) * (255 / 63);
      rgb[o + 2] = (v & 0x1f) * (255 / 31);
      return true;
    }
    case PixelFormat.rgbw8: {
      if (k * 4 + 3 >= pixels.length) return false;
      const w = pixels[k * 4 + 3] ?? 0;
      rgb[o] = (pixels[k * 4] ?? 0) + w;
      rgb[o + 1] = (pixels[k * 4 + 1] ?? 0) + w;
      rgb[o + 2] = (pixels[k * 4 + 2] ?? 0) + w;
      return true;
    }
    case PixelFormat.rgb16f: {
      if (k * 6 + 5 >= pixels.length) return false;
      rgb[o] = linearToByte(halfToFloat(view.getUint16(k * 6, true)));
      rgb[o + 1] = linearToByte(halfToFloat(view.getUint16(k * 6 + 2, true)));
      rgb[o + 2] = linearToByte(halfToFloat(view.getUint16(k * 6 + 4, true)));
      return true;
    }
    default: {
      if (k * 3 + 2 >= pixels.length) return false;
      rgb[o] = pixels[k * 3] ?? 0;
      rgb[o + 1] = pixels[k * 3 + 1] ?? 0;
      rgb[o + 2] = pixels[k * 3 + 2] ?? 0;
      return true;
    }
  }
}

/** The window to frame for lit bounds `[u0, v0, u1, v1]` (or the whole stage), fitted to the image aspect. */
export function fitWindow(
  bounds: readonly [number, number, number, number] | null,
  geom: Pick<ThumbGeometry, 'extentU' | 'extentV' | 'spacing'>,
  aspect: number,
): { cx: number; cy: number; hw: number; hh: number } {
  let u0: number;
  let v0: number;
  let u1: number;
  let v1: number;
  if (bounds === null) {
    [u0, v0, u1, v1] = [0, 0, geom.extentU, geom.extentV];
  } else {
    [u0, v0, u1, v1] = bounds;
    // Room around the lit pixels: their splats, plus a margin that grows with the bounds.
    const pad = Math.max(geom.spacing, FIT_PADDING * Math.max(u1 - u0, v1 - v0));
    u0 -= pad;
    v0 -= pad;
    u1 += pad;
    v1 += pad;
  }
  let hw = (u1 - u0) / 2;
  let hh = (v1 - v0) / 2;
  const minHalf = (MIN_FIT_FRACTION * Math.max(geom.extentU, geom.extentV)) / 2;
  hw = Math.max(hw, minHalf);
  hh = Math.max(hh, minHalf / aspect);
  if (hw / hh < aspect) hw = hh * aspect;
  else hh = hw / aspect;
  if (bounds === null) {
    // The whole stage keeps a small margin (the old 6 %).
    hw *= 1.06;
    hh *= 1.06;
  }
  return { cx: (u0 + u1) / 2, cy: (v0 + v1) / 2, hw, hh };
}

/**
 * Rasterizes one decoded frame into `out` (RGBA8, `width × height`, opaque
 * black background). `pixels` holds `count` pixels in `format`, pixel `k`
 * being PixelTable index `first + k × decimate`. `nowMs` drives the framing's
 * history and easing. Returns the number of pixels that landed on the image.
 */
export function rasterThumb(
  pixels: Uint8Array,
  format: number,
  first: number,
  count: number,
  decimate: number,
  geom: ThumbGeometry,
  width: number,
  height: number,
  out: Uint8Array | Uint8ClampedArray,
  scratch: ThumbScratch,
  nowMs: number,
): number {
  const { uv } = geom;
  const d = Math.max(1, decimate);
  if (scratch.rgb.length < count * 3) scratch.rgb = new Float32Array(count * 3);
  const { accum, glow, rgb, view } = scratch;
  const data = new DataView(pixels.buffer, pixels.byteOffset, pixels.byteLength);

  // 1. Decode, and the bounds of the lit pixels of this frame.
  let n = 0;
  let lit = 0;
  let lu0 = Infinity;
  let lv0 = Infinity;
  let lu1 = -Infinity;
  let lv1 = -Infinity;
  for (let k = 0; k < count; k += 1) {
    if (!decodePixel(pixels, data, format, k, rgb)) break;
    n = k + 1;
    const r = rgb[k * 3] ?? 0;
    const g = rgb[k * 3 + 1] ?? 0;
    const b = rgb[k * 3 + 2] ?? 0;
    if (r <= LIT_THRESHOLD && g <= LIT_THRESHOLD && b <= LIT_THRESHOLD) continue;
    lit += 1;
    const idx = first + k * d;
    const u = uv[idx * 2] ?? Number.NaN;
    const v = uv[idx * 2 + 1] ?? Number.NaN;
    if (!Number.isFinite(u) || !Number.isFinite(v)) continue;
    if (u < lu0) lu0 = u;
    if (u > lu1) lu1 = u;
    if (v < lv0) lv0 = v;
    if (v > lv1) lv1 = v;
  }

  view.lastLit = lit;

  // 2. Lit bounds over the last 500 ms → target window, eased.
  const h = view.history;
  const slot = view.head * 5;
  h[slot] = nowMs;
  h[slot + 1] = Number.isFinite(lu0) ? lu0 : Number.NaN;
  h[slot + 2] = lv0;
  h[slot + 3] = lu1;
  h[slot + 4] = lv1;
  view.head = (view.head + 1) % HISTORY;
  let bu0 = Infinity;
  let bv0 = Infinity;
  let bu1 = -Infinity;
  let bv1 = -Infinity;
  for (let i = 0; i < HISTORY; i += 1) {
    const t = h[i * 5] ?? Number.NaN;
    const u0 = h[i * 5 + 1] ?? Number.NaN;
    if (!(nowMs - t <= FIT_WINDOW_MS) || Number.isNaN(u0)) continue;
    bu0 = Math.min(bu0, u0);
    bv0 = Math.min(bv0, h[i * 5 + 2] ?? Infinity);
    bu1 = Math.max(bu1, h[i * 5 + 3] ?? -Infinity);
    bv1 = Math.max(bv1, h[i * 5 + 4] ?? -Infinity);
  }
  const target = fitWindow(Number.isFinite(bu0) ? [bu0, bv0, bu1, bv1] : null, geom, width / height);
  if (!view.placed) {
    view.cx = target.cx;
    view.cy = target.cy;
    view.hw = target.hw;
    view.hh = target.hh;
    view.placed = true;
  } else {
    const dt = Math.min(1000, Math.max(0, nowMs - view.lastMs));
    const a = 1 - Math.exp(-dt / FIT_TAU_MS);
    view.cx += (target.cx - view.cx) * a;
    view.cy += (target.cy - view.cy) * a;
    view.hw += (target.hw - view.hw) * a;
    view.hh += (target.hh - view.hh) * a;
  }
  view.lastMs = nowMs;

  // 3. Splat every pixel as a soft disc (peak 1, smooth fall-off to the radius).
  accum.fill(0);
  const scale = width / (2 * view.hw);
  const left = view.cx - view.hw;
  const bottom = view.cy - view.hh;
  const radius = Math.min(SPLAT_MAX, Math.max(SPLAT_MIN, geom.spacing * scale * SPLAT_SPACING));
  const r2 = radius * radius;
  const reach = Math.ceil(radius);
  let landed = 0;
  for (let k = 0; k < n; k += 1) {
    const idx = first + k * d;
    const u = uv[idx * 2] ?? Number.NaN;
    const v = uv[idx * 2 + 1] ?? Number.NaN;
    if (!Number.isFinite(u) || !Number.isFinite(v)) continue;
    const px = (u - left) * scale;
    const py = height - (v - bottom) * scale;
    if (px < -reach || px >= width + reach || py < -reach || py >= height + reach) continue;
    const r = rgb[k * 3] ?? 0;
    const g = rgb[k * 3 + 1] ?? 0;
    const b = rgb[k * 3 + 2] ?? 0;
    if (px >= 0 && px < width && py >= 0 && py < height) landed += 1;
    if (r === 0 && g === 0 && b === 0) continue;
    if (radius <= 1) {
      // Dense pixels: one cell each (several pixels per cell add up, as before).
      const cx = Math.floor(px);
      const cy = Math.floor(py);
      if (cx < 0 || cx >= width || cy < 0 || cy >= height) continue;
      const o = (cy * width + cx) * 3;
      accum[o] = (accum[o] ?? 0) + r;
      accum[o + 1] = (accum[o + 1] ?? 0) + g;
      accum[o + 2] = (accum[o + 2] ?? 0) + b;
      continue;
    }
    const xa = Math.max(0, Math.floor(px - radius));
    const xb = Math.min(width - 1, Math.ceil(px + radius));
    const ya = Math.max(0, Math.floor(py - radius));
    const yb = Math.min(height - 1, Math.ceil(py + radius));
    for (let y = ya; y <= yb; y += 1) {
      const dy = y + 0.5 - py;
      for (let x = xa; x <= xb; x += 1) {
        const dx = x + 0.5 - px;
        const q = (dx * dx + dy * dy) / r2;
        if (q >= 1) continue;
        const w = (1 - q) * (1 - q);
        const o = (y * width + x) * 3;
        accum[o] = (accum[o] ?? 0) + r * w;
        accum[o + 1] = (accum[o + 1] ?? 0) + g * w;
        accum[o + 2] = (accum[o + 2] ?? 0) + b * w;
      }
    }
  }

  // 4. Bloom: box-filter into the ¼-res glow buffer, add back bilinearly (07 §10.7).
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
        const low = sample(x0, y0 + 1, c) * (1 - tx) + sample(x0 + 1, y0 + 1, c) * tx;
        const bloom = (top * (1 - ty) + low * ty) * GLOW_GAIN;
        out[o + c] = Math.min(255, Math.round((accum[i + c] ?? 0) + bloom));
      }
      out[o + 3] = 255;
    }
  }
  return landed;
}

/** How much of the stage the current framing shows (1 = the whole stage, 0.1 = the closest zoom). */
export function thumbZoom(view: ThumbView, geom: Pick<ThumbGeometry, 'extentU' | 'extentV'>): number {
  const zu = (2 * view.hw) / Math.max(geom.extentU, 1e-6);
  const zv = (2 * view.hh) / Math.max(geom.extentV, 1e-6);
  return Math.min(1, zu, zv);
}
