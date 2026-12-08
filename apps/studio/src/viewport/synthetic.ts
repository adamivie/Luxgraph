/**
 * Synthetic stage + stream for the perf harness and visual goldens
 * (docs/dev/M1c-frontend.md §7): a deterministic 1 M-pixel layout (e.g. a
 * 1000 × 1000 matrix wall plus props) encoded as an LXPG blob, and a moving
 * gradient/plasma encoded as LXB1 `pixels` frames (raw, lz4, delta_lz4) at a
 * chosen rate and decimation, so Playwright can drive the real decode →
 * viewport path without an engine. Shared by the mock engine
 * (`tests/mock-engine`) and the `/__perf/stage` harness route.
 *
 * Owner: stage agent.
 */

import { encodeLxpg, type LxpgEmitter } from './lxpg';

export interface SyntheticStageOptions {
  readonly pixels: number;
  readonly props: number;
  readonly seed: number;
}

export interface SyntheticStage {
  readonly lxpg: ArrayBuffer;
  readonly len: number;
  readonly topo: bigint;
  readonly geom: bigint;
  /** Matrix wall width in pixels (the colour pattern wraps on it). */
  readonly wallWidth: number;
  readonly emitters: readonly LxpgEmitter[];
}

function rng(seed: number): () => number {
  let x = seed >>> 0 || 0x9e3779b9;
  return () => {
    x ^= x << 13;
    x >>>= 0;
    x ^= x >>> 17;
    x ^= x << 5;
    x >>>= 0;
    return x / 0x1_0000_0000;
  };
}

/** Wall width for `len` pixels (4:5 aspect for 80 % of the pixels). */
export function wallWidthFor(len: number): number {
  return Math.max(1, Math.round(Math.sqrt(len * 0.8 * 1.25)));
}

/**
 * A matrix wall (80 % of the pixels, 20 m wide, standing at z = 0) plus
 * `props` arches and lines on the ground in front of it, deterministic for a
 * seed.
 */
export function syntheticStage(opts: SyntheticStageOptions): SyntheticStage {
  const len = Math.max(1, Math.floor(opts.pixels));
  const props = Math.max(0, Math.floor(opts.props));
  const random = rng(opts.seed);
  const pos = new Float32Array(len * 3);
  const emitter = new Uint32Array(len);
  const emitters: LxpgEmitter[] = [];
  const wallW = wallWidthFor(len);
  const wallLen = props === 0 ? len : Math.min(len, wallW * Math.max(1, Math.floor((len * 0.8) / wallW)));
  const pitch = 20 / wallW;
  for (let i = 0; i < wallLen; i += 1) {
    const x = i % wallW;
    const y = Math.floor(i / wallW);
    pos[i * 3] = -10 + (x + 0.5) * pitch;
    pos[i * 3 + 1] = 0.5 + (y + 0.5) * pitch;
    pos[i * 3 + 2] = 0;
  }
  emitters.push({ first: 0, len: wallLen, bulbM: pitch * 0.8, colorRgb: 0xffffff, kind: 0 });
  const rest = len - wallLen;
  for (let p = 0; p < props && rest > 0; p += 1) {
    const first = wallLen + Math.floor((rest * p) / props);
    const end = wallLen + Math.floor((rest * (p + 1)) / props);
    const n = end - first;
    if (n <= 0) continue;
    const cx = -9 + random() * 18;
    const cz = 1 + random() * 6;
    const arch = random() < 0.5;
    const w = 0.5 + random() * 2;
    for (let k = 0; k < n; k += 1) {
      const t = n === 1 ? 0.5 : k / (n - 1);
      const i = first + k;
      emitter[i] = emitters.length;
      if (arch) {
        const a = Math.PI * (1 - t);
        pos[i * 3] = cx + Math.cos(a) * w;
        pos[i * 3 + 1] = Math.sin(a) * w * 0.8;
      } else {
        pos[i * 3] = cx - w + 2 * w * t;
        pos[i * 3 + 1] = 0.05;
      }
      pos[i * 3 + 2] = cz;
    }
    emitters.push({ first, len: n, bulbM: 0.03, colorRgb: 0xffffff, kind: 0 });
  }
  const topo = BigInt(1 + (opts.seed >>> 0));
  const geom = topo;
  return { lxpg: encodeLxpg({ topo, geom, pos, emitter, emitters }), len, topo, geom, wallWidth: wallW, emitters };
}

/**
 * RGB8 colours of frame `n` of the synthetic pattern for `ceil(len / decimate)`
 * pixels (deterministic): a moving plasma over the wall grid. 100 % levels
 * (no brightness cap).
 */
export function syntheticColours(len: number, decimate: number, frame: number, out: Uint8Array): void {
  const d = Math.max(1, Math.floor(decimate));
  const count = Math.min(Math.ceil(len / d), Math.floor(out.length / 3));
  const w = wallWidthFor(len);
  const h = Math.ceil(len / w);
  const t = frame * 0.05;
  // Separable lookup tables: per-pixel work is three adds and a palette read.
  const col = new Float32Array(w);
  const row = new Float32Array(h);
  const diag = new Float32Array(w + h);
  for (let x = 0; x < w; x += 1) col[x] = Math.sin((x / w) * 9 + t);
  for (let y = 0; y < h; y += 1) row[y] = Math.sin((y / w) * 7 - t * 1.3);
  for (let s = 0; s < w + h; s += 1) diag[s] = Math.sin((s / w) * 5 + t * 0.7);
  const palette = huePalette(t * 0.02);
  for (let k = 0; k < count; k += 1) {
    const i = k * d;
    const y = Math.floor(i / w);
    const x = i - y * w;
    const v = (col[x] ?? 0) + (row[y] ?? 0) + (diag[x + y] ?? 0);
    const p = Math.min(255, Math.max(0, Math.floor((v / 6 + 0.5) * 255))) * 3;
    const o = k * 3;
    out[o] = palette[p] ?? 0;
    out[o + 1] = palette[p + 1] ?? 0;
    out[o + 2] = palette[p + 2] ?? 0;
  }
}

/** 256-entry full-saturation hue wheel, rotated by `shift` turns. */
function huePalette(shift: number): Uint8Array {
  const pal = new Uint8Array(256 * 3);
  for (let n = 0; n < 256; n += 1) {
    const hue = (n / 256 + shift) % 1;
    const r = Math.abs(hue * 6 - 3) - 1;
    const g = 2 - Math.abs(hue * 6 - 2);
    const b = 2 - Math.abs(hue * 6 - 4);
    pal[n * 3] = Math.round(Math.min(1, Math.max(0, r)) * 255);
    pal[n * 3 + 1] = Math.round(Math.min(1, Math.max(0, g)) * 255);
    pal[n * 3 + 2] = Math.round(Math.min(1, Math.max(0, b)) * 255);
  }
  return pal;
}

/** A left-to-right gradient over `count` pixels (exit test 9 reference picture). */
export function gradientColours(count: number, out: Uint8Array): void {
  for (let k = 0; k < count && k * 3 + 2 < out.length; k += 1) {
    const t = count <= 1 ? 0 : k / (count - 1);
    out[k * 3] = Math.round(255 * (1 - t));
    out[k * 3 + 1] = Math.round(255 * Math.sin(Math.PI * t));
    out[k * 3 + 2] = Math.round(255 * t);
  }
}
