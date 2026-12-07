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

export class PixelGeometryCache {
  constructor(_fetch: GeometryFetch, _opts: { readonly maxEntries: number; readonly settleMs: number }) {
    throw new Error('owner: stage agent');
  }

  /** Resolves with the blob for `key` (shared in-flight request; aborts superseded ones). */
  readonly get = (_key: GeometryKey): Promise<ArrayBuffer> => {
    throw new Error('owner: stage agent');
  };

  /** A `stage.layout` arrived: schedules the (debounced) refetch. */
  readonly onLayout = (_key: GeometryKey) => {
    throw new Error('owner: stage agent');
  };

  readonly dispose = (): void => {
    throw new Error('owner: stage agent');
  };
}
