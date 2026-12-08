/**
 * `ThumbnailCache` (07 §8.6): LRU of bitmaps keyed by `(instance, node,
 * port)` with a 64 MB cap (bitmaps closed on eviction), plus low-res (64×36)
 * snapshots persisted per graph in prefs, so a reopened project shows
 * thumbnails at once. Nodes without an open tap show the cached bitmap greyed
 * 30 % with a "paused" glyph — never blank.
 *
 * Generic over the bitmap so tests run without `ImageBitmap` (jsdom has none).
 *
 * Owner: panels agent.
 */

import { type Prefs } from '@/shell';

import { type TapImage } from './imageFrame';

export const THUMBNAIL_CACHE_BYTES = 64 * 1024 * 1024;

/** What the cache needs of a bitmap (`ImageBitmap` satisfies it). */
export interface BitmapLike {
  readonly width: number;
  readonly height: number;
  close(): void;
}

export interface ThumbnailEntry<B extends BitmapLike = ImageBitmap> {
  /** The bloomed image (null for scalar previews, which are drawn as a swatch + sparkline). */
  readonly bitmap: B | null;
  readonly at: number;
  readonly live: boolean;
  /** Mean display luminance of the frame (0..1): the card's glow follows it (07 §7.4). */
  readonly luminance: number;
  /** Scalar previews: the linear RGBA value (swatch / sparkline), else null. */
  readonly scalar: readonly [number, number, number, number] | null;
}

/** Cache key of a tap (`instance` = `GraphOwner` JSON text or `auto`). */
export function thumbKey(instance: string, node: string, port: string): string {
  return `${instance}|${node}|${port}`;
}

/** Last scalar values of a node kept for the sparkline (≈ 4 s at 15 Hz). */
export const SPARKLINE_LEN = 60;

export class ThumbnailCache<B extends BitmapLike = ImageBitmap> {
  private readonly capBytes: number;
  /** Insertion order = LRU order (oldest first). */
  private readonly entries = new Map<string, ThumbnailEntry<B>>();
  private readonly scalars = new Map<string, number[]>();
  private readonly listeners = new Map<string, Set<() => void>>();
  private held = 0;
  private disposed = false;

  constructor(capBytes: number = THUMBNAIL_CACHE_BYTES) {
    this.capBytes = Math.max(0, capBytes);
  }

  get(key: string): ThumbnailEntry<B> | undefined {
    return this.entries.get(key);
  }

  /** Recent scalar samples of a key (oldest first). */
  history(key: string): readonly number[] {
    return this.scalars.get(key) ?? [];
  }

  /** Stores a bitmap (the previous one for the key is closed) and marks the key live. */
  put(key: string, bitmap: B, at: number, luminance = 0): void {
    if (this.disposed) {
      bitmap.close();
      return;
    }
    this.replace(key, { bitmap, at, live: true, luminance, scalar: null });
  }

  /** Stores a scalar preview (drawn as a swatch + sparkline) and marks the key live. */
  putScalar(key: string, at: number, value: readonly [number, number, number, number]): void {
    if (this.disposed) return;
    const hist = this.scalars.get(key) ?? [];
    hist.push(value[0]);
    if (hist.length > SPARKLINE_LEN) hist.splice(0, hist.length - SPARKLINE_LEN);
    this.scalars.set(key, hist);
    const lum = Math.min(1, Math.max(0, 0.2126 * value[0] + 0.7152 * value[1] + 0.0722 * value[2]));
    this.replace(key, { bitmap: null, at, live: true, luminance: lum, scalar: value });
  }

  /** Marks a key paused (tap closed) without dropping its bitmap. */
  pause(key: string): void {
    const e = this.entries.get(key);
    if (!e?.live) return;
    this.entries.set(key, { ...e, live: false });
    this.emit(key);
  }

  /** Drops a key's bitmap and samples (the engine ended its stream: the target is gone). */
  drop(key: string): void {
    const e = this.entries.get(key);
    this.scalars.delete(key);
    if (e === undefined) return;
    this.entries.delete(key);
    this.held -= sizeOf(e.bitmap);
    e.bitmap?.close();
    this.emit(key);
  }

  subscribe(key: string, fn: () => void): () => void {
    let set = this.listeners.get(key);
    if (set === undefined) {
      set = new Set();
      this.listeners.set(key, set);
    }
    set.add(fn);
    return () => {
      const s = this.listeners.get(key);
      s?.delete(fn);
      if (s?.size === 0) this.listeners.delete(key);
    };
  }

  /** Bytes held (w × h × 4 per bitmap). */
  bytes(): number {
    return this.held;
  }

  keys(): readonly string[] {
    return [...this.entries.keys()];
  }

  dispose(): void {
    this.disposed = true;
    for (const e of this.entries.values()) e.bitmap?.close();
    this.entries.clear();
    this.scalars.clear();
    this.held = 0;
    const keys = [...this.listeners.keys()];
    for (const k of keys) this.emit(k);
    this.listeners.clear();
  }

  private replace(key: string, entry: ThumbnailEntry<B>): void {
    const prev = this.entries.get(key);
    if (prev !== undefined) {
      this.entries.delete(key);
      this.held -= sizeOf(prev.bitmap);
      if (prev.bitmap !== entry.bitmap) prev.bitmap?.close();
    }
    this.entries.set(key, entry);
    this.held += sizeOf(entry.bitmap);
    this.evict(key);
    this.emit(key);
  }

  /** Drops least recently stored entries until under the cap (never the key just stored). */
  private evict(keep: string): void {
    for (const [k, e] of this.entries) {
      if (this.held <= this.capBytes) return;
      if (k === keep) continue;
      this.entries.delete(k);
      this.scalars.delete(k);
      this.held -= sizeOf(e.bitmap);
      e.bitmap?.close();
      this.emit(k);
    }
  }

  private emit(key: string): void {
    const set = this.listeners.get(key);
    if (set === undefined) return;
    for (const fn of [...set]) fn();
  }
}

function sizeOf(b: BitmapLike | null): number {
  return b === null ? 0 : Math.max(0, b.width) * Math.max(0, b.height) * 4;
}

// ---- persisted low-res snapshots (07 §8.6) -------------------------------------------------

export const SNAPSHOT_W = 64;
export const SNAPSHOT_H = 36;
/** Snapshots kept per graph (most recent first): a cache bound, not a user limit. */
export const SNAPSHOTS_PER_GRAPH = 256;

export function snapshotPrefKey(graph: string): string {
  return `graph.thumbs:${graph}`;
}

/** Box-filtered 64×36 RGBA8 copy of a tap image (aspect kept, letterboxed in black). */
export function downscale(image: Extract<TapImage, { kind: 'rgba8' }>): Uint8ClampedArray {
  const out = new Uint8ClampedArray(SNAPSHOT_W * SNAPSHOT_H * 4);
  const scale = Math.max(image.w / SNAPSHOT_W, image.h / SNAPSHOT_H);
  const dw = Math.min(SNAPSHOT_W, Math.max(1, Math.round(image.w / scale)));
  const dh = Math.min(SNAPSHOT_H, Math.max(1, Math.round(image.h / scale)));
  const ox = Math.floor((SNAPSHOT_W - dw) / 2);
  const oy = Math.floor((SNAPSHOT_H - dh) / 2);
  for (let y = 0; y < dh; y++) {
    const sy0 = Math.floor((y * image.h) / dh);
    const sy1 = Math.max(sy0 + 1, Math.floor(((y + 1) * image.h) / dh));
    for (let x = 0; x < dw; x++) {
      const sx0 = Math.floor((x * image.w) / dw);
      const sx1 = Math.max(sx0 + 1, Math.floor(((x + 1) * image.w) / dw));
      let r = 0;
      let g = 0;
      let b = 0;
      let a = 0;
      for (let sy = sy0; sy < sy1; sy++)
        for (let sx = sx0; sx < sx1; sx++) {
          const o = (sy * image.w + sx) * 4;
          r += image.texels[o] ?? 0;
          g += image.texels[o + 1] ?? 0;
          b += image.texels[o + 2] ?? 0;
          a += image.texels[o + 3] ?? 0;
        }
      const n = (sy1 - sy0) * (sx1 - sx0);
      const d = ((oy + y) * SNAPSHOT_W + ox + x) * 4;
      out[d] = r / n;
      out[d + 1] = g / n;
      out[d + 2] = b / n;
      out[d + 3] = a / n;
    }
  }
  return out;
}

function toBase64(bytes: Uint8ClampedArray): string {
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000)
    s += String.fromCharCode(...bytes.subarray(i, Math.min(bytes.length, i + 0x8000)));
  return btoa(s);
}

function fromBase64(text: string): Uint8ClampedArray | null {
  try {
    const bin = atob(text);
    const out = new Uint8ClampedArray(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

type SnapshotMap = Readonly<Record<string, string>>;

function parseSnapshots(raw: unknown): SnapshotMap | undefined {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) if (typeof v === 'string') out[k] = v;
  return out;
}

/** Per-graph snapshot store in prefs (`graph.thumbs:{graph}` → node key → base64 RGBA8 64×36). */
export class SnapshotStore {
  private readonly prefs: Prefs;

  constructor(prefs: Prefs) {
    this.prefs = prefs;
  }

  /** The stored snapshot of `node` in `graph` as a 64×36 tap image, if any. */
  load(graph: string, node: string): Extract<TapImage, { kind: 'rgba8' }> | null {
    const map = this.prefs.get(snapshotPrefKey(graph), parseSnapshots, {});
    const text = map[node];
    if (text === undefined) return null;
    const texels = fromBase64(text);
    if (texels?.length !== SNAPSHOT_W * SNAPSHOT_H * 4) return null;
    return { kind: 'rgba8', w: SNAPSHOT_W, h: SNAPSHOT_H, texels };
  }

  /** Stores a snapshot (most recent first; the oldest beyond {@link SNAPSHOTS_PER_GRAPH} are dropped). */
  save(graph: string, node: string, image: Extract<TapImage, { kind: 'rgba8' }>): void {
    const key = snapshotPrefKey(graph);
    const map = this.prefs.get(key, parseSnapshots, {});
    const next: Record<string, string> = { [node]: toBase64(downscale(image)) };
    for (const [k, v] of Object.entries(map)) {
      if (k === node) continue;
      if (Object.keys(next).length >= SNAPSHOTS_PER_GRAPH) break;
      next[k] = v;
    }
    this.prefs.set(key, next);
  }
}
