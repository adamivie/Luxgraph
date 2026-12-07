/**
 * Image processing for the pre-blurred viewport copy (07 §7.2, SC-07-5):
 * separable Gaussian blur and the CSS `saturate()` matrix on RGBA pixels, so
 * glass over the 3D viewport matches `backdrop-filter: blur() saturate()`
 * (VD-7). Pure, allocation-bounded (one scratch buffer per call), used by the
 * main-thread fallback here and by the viewport worker later.
 */

/** Normalised 1D Gaussian kernel with radius ⌈3σ⌉. */
export function gaussianKernel(sigma: number): Float32Array {
  if (!(sigma > 0)) return Float32Array.of(1);
  const radius = Math.ceil(sigma * 3);
  const k = new Float32Array(radius * 2 + 1);
  let sum = 0;
  for (let i = -radius; i <= radius; i += 1) {
    const v = Math.exp(-(i * i) / (2 * sigma * sigma));
    k[i + radius] = v;
    sum += v;
  }
  for (let i = 0; i < k.length; i += 1) k[i] = (k[i] ?? 0) / sum;
  return k;
}

/**
 * In-place separable Gaussian blur of an RGBA image (edge pixels extended,
 * as the compositor does for backdrop blur at the viewport edge).
 */
export function gaussianBlurRGBA(data: Uint8ClampedArray, width: number, height: number, sigma: number): void {
  if (data.length !== width * height * 4) throw new Error('RGBA buffer does not match dimensions');
  const kernel = gaussianKernel(sigma);
  const radius = (kernel.length - 1) / 2;
  if (radius === 0) return;
  const tmp = new Float32Array(data.length);
  // Horizontal pass: data → tmp.
  for (let y = 0; y < height; y += 1) {
    const row = y * width;
    for (let x = 0; x < width; x += 1) {
      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;
      for (let k = -radius; k <= radius; k += 1) {
        const sx = Math.min(width - 1, Math.max(0, x + k));
        const w = kernel[k + radius] ?? 0;
        const i = (row + sx) * 4;
        r += (data[i] ?? 0) * w;
        g += (data[i + 1] ?? 0) * w;
        b += (data[i + 2] ?? 0) * w;
        a += (data[i + 3] ?? 0) * w;
      }
      const o = (row + x) * 4;
      tmp[o] = r;
      tmp[o + 1] = g;
      tmp[o + 2] = b;
      tmp[o + 3] = a;
    }
  }
  // Vertical pass: tmp → data.
  for (let x = 0; x < width; x += 1) {
    for (let y = 0; y < height; y += 1) {
      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;
      for (let k = -radius; k <= radius; k += 1) {
        const sy = Math.min(height - 1, Math.max(0, y + k));
        const w = kernel[k + radius] ?? 0;
        const i = (sy * width + x) * 4;
        r += (tmp[i] ?? 0) * w;
        g += (tmp[i + 1] ?? 0) * w;
        b += (tmp[i + 2] ?? 0) * w;
        a += (tmp[i + 3] ?? 0) * w;
      }
      const o = (y * width + x) * 4;
      data[o] = r;
      data[o + 1] = g;
      data[o + 2] = b;
      data[o + 3] = a;
    }
  }
}

/** In-place CSS `saturate(s)` (Filter Effects §13.2 matrix, applied to sRGB values as browsers do). */
export function saturateRGBA(data: Uint8ClampedArray, s: number): void {
  const m = [
    0.213 + 0.787 * s,
    0.715 - 0.715 * s,
    0.072 - 0.072 * s,
    0.213 - 0.213 * s,
    0.715 + 0.285 * s,
    0.072 - 0.072 * s,
    0.213 - 0.213 * s,
    0.715 - 0.715 * s,
    0.072 + 0.928 * s,
  ] as const;
  for (let i = 0; i < data.length; i += 4) {
    const r = data[i] ?? 0;
    const g = data[i + 1] ?? 0;
    const b = data[i + 2] ?? 0;
    data[i] = m[0] * r + m[1] * g + m[2] * b;
    data[i + 1] = m[3] * r + m[4] * g + m[5] * b;
    data[i + 2] = m[6] * r + m[7] * g + m[8] * b;
  }
}
