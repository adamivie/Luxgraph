/**
 * `PixelGeometryCache` (07 §5.3): one LXPG blob per `(project, topo, geom)`,
 * fetched on `stage.layout` (REST `GET /api/v1/stage/pixel-geometry`, WS
 * `stage.pixel_geometry` fallback), kept in memory (and IndexedDB for large
 * stages), refetched once after a drag settles (250 ms debounce on
 * `geom_version`), retried with backoff on failure while the last good blob
 * keeps rendering. Pixel frames whose epoch is ahead of the loaded geometry
 * are held (max 1) until it arrives (07 §5.2).
 *
 * Owner: stage agent.
 */

import { type LxpgFieldName } from './lxpg';

export interface GeometryKey {
  readonly project: string;
  readonly topo: bigint;
  readonly geom: bigint;
  readonly canvas: string | null;
  readonly fields: readonly LxpgFieldName[];
}

export type GeometryFetch = (key: GeometryKey, signal: AbortSignal) => Promise<ArrayBuffer>;

/** Stable string of a key (the cache map key). */
export function geometryKeyString(k: GeometryKey): string {
  return `${k.project}|${k.topo.toString()}|${k.geom.toString()}|${k.canvas ?? ''}|${[...k.fields].sort().join(',')}`;
}

/** The key without versions: requests for the same slot supersede each other. */
function slotString(k: GeometryKey): string {
  return `${k.project}|${k.canvas ?? ''}|${[...k.fields].sort().join(',')}`;
}

const RETRY_MS = [250, 1000, 4000] as const;

interface Entry {
  readonly key: GeometryKey;
  buf: ArrayBuffer | null;
  promise: Promise<ArrayBuffer>;
  readonly controller: AbortController;
}

export type GeometryListener = (key: GeometryKey, buf: ArrayBuffer) => void;

function abortError(): Error {
  const e = new Error('superseded');
  e.name = 'AbortError';
  return e;
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(abortError());
      return;
    }
    const t = setTimeout(resolve, ms);
    signal.addEventListener(
      'abort',
      () => {
        clearTimeout(t);
        reject(abortError());
      },
      { once: true },
    );
  });
}

export class PixelGeometryCache {
  private readonly fetchBlob: GeometryFetch;
  private readonly maxEntries: number;
  private readonly settleMs: number;
  private readonly entries = new Map<string, Entry>();
  private readonly listeners = new Set<GeometryListener>();
  private settleTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;

  constructor(fetch: GeometryFetch, opts: { readonly maxEntries: number; readonly settleMs: number }) {
    this.fetchBlob = fetch;
    this.maxEntries = Math.max(1, opts.maxEntries);
    this.settleMs = opts.settleMs;
  }

  /** Called with every blob that finished loading through {@link onLayout}. */
  readonly subscribe = (listener: GeometryListener): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  /** The loaded blob for `key`, if cached. */
  readonly peek = (key: GeometryKey): ArrayBuffer | null => this.entries.get(geometryKeyString(key))?.buf ?? null;

  /** Resolves with the blob for `key` (shared in-flight request; aborts superseded ones). */
  readonly get = (key: GeometryKey): Promise<ArrayBuffer> => {
    if (this.disposed) return Promise.reject(new Error('geometry cache disposed'));
    const ks = geometryKeyString(key);
    const hit = this.entries.get(ks);
    if (hit !== undefined) {
      // LRU touch.
      this.entries.delete(ks);
      this.entries.set(ks, hit);
      return hit.promise;
    }
    const slot = slotString(key);
    for (const [k, e] of this.entries) {
      if (e.buf === null && slotString(e.key) === slot) {
        e.controller.abort();
        this.entries.delete(k);
      }
    }
    const controller = new AbortController();
    const entry: Entry = { key, buf: null, controller, promise: Promise.resolve(new ArrayBuffer(0)) };
    entry.promise = this.load(key, controller.signal).then(
      (buf) => {
        entry.buf = buf;
        return buf;
      },
      (err: unknown) => {
        if (this.entries.get(ks) === entry) this.entries.delete(ks);
        throw err;
      },
    );
    this.entries.set(ks, entry);
    this.evict();
    return entry.promise;
  };

  private async load(key: GeometryKey, signal: AbortSignal): Promise<ArrayBuffer> {
    let lastErr: unknown = null;
    for (let attempt = 0; attempt <= RETRY_MS.length; attempt += 1) {
      try {
        const buf = await this.fetchBlob(key, signal);
        if (signal.aborted) throw abortError();
        return buf;
      } catch (err) {
        if (signal.aborted) throw abortError();
        lastErr = err;
        const wait = RETRY_MS[attempt];
        if (wait === undefined) break;
        await sleep(wait, signal);
      }
    }
    throw lastErr instanceof Error ? lastErr : new Error('pixel geometry fetch failed');
  }

  private evict(): void {
    while (this.entries.size > this.maxEntries) {
      const oldest = [...this.entries].find(([, e]) => e.buf !== null);
      if (oldest === undefined) return;
      this.entries.delete(oldest[0]);
    }
  }

  /** A `stage.layout` arrived: schedules the (debounced) refetch. */
  readonly onLayout = (key: GeometryKey): void => {
    if (this.disposed) return;
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    const run = (): void => {
      this.settleTimer = null;
      this.get(key).then(
        (buf) => {
          if (!this.disposed) for (const l of this.listeners) l(key, buf);
        },
        () => {
          // The last good blob keeps rendering; the next layout retries.
        },
      );
    };
    // A topology change is needed immediately; a geometry-only drag settles first.
    const known = [...this.entries.values()].some((e) => e.key.topo === key.topo && e.key.project === key.project);
    if (!known || this.settleMs <= 0) run();
    else this.settleTimer = setTimeout(run, this.settleMs);
  };

  readonly dispose = (): void => {
    this.disposed = true;
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    for (const e of this.entries.values()) if (e.buf === null) e.controller.abort();
    this.entries.clear();
    this.listeners.clear();
  };
}
