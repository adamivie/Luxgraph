/**
 * `ThumbnailCache` (07 §8.6): LRU of `ImageBitmap`s keyed by
 * `(instance, node, port)` with a 64 MB cap (bitmaps closed on eviction), and
 * low-res (64×36) snapshots persisted per graph in prefs so a reopened project
 * shows thumbnails at once. Nodes without an open tap show the cached bitmap
 * greyed 30 % with a "paused" glyph — never blank.
 *
 * Owner: panels agent.
 */

export const THUMBNAIL_CACHE_BYTES = 64 * 1024 * 1024;

export interface ThumbnailEntry {
  readonly bitmap: ImageBitmap;
  readonly at: number;
  readonly live: boolean;
}

export class ThumbnailCache {
  constructor(_capBytes?: number) {
    throw new Error('owner: panels agent');
  }

  get(_key: string): ThumbnailEntry | undefined {
    throw new Error('owner: panels agent');
  }

  /** Stores a bitmap (the previous one for the key is closed). */
  put(_key: string, _bitmap: ImageBitmap, _at: number): void {
    throw new Error('owner: panels agent');
  }

  /** Marks a key paused (tap closed) without dropping its bitmap. */
  pause(_key: string): void {
    throw new Error('owner: panels agent');
  }

  subscribe(_key: string, _fn: () => void): () => void {
    throw new Error('owner: panels agent');
  }

  /** Bytes held (w × h × 4 per bitmap). */
  bytes(): number {
    throw new Error('owner: panels agent');
  }

  dispose(): void {
    throw new Error('owner: panels agent');
  }
}
