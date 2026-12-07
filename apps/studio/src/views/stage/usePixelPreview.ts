/**
 * Preview data hook (07 §5): subscribes to `stage.layout`, fetches pixel
 * geometry through the `PixelGeometryCache`, resolves `stage.emitters`
 * (emitter index ↔ prop id), opens the refcounted `pixels` stream with the
 * parameters chosen by the `PreviewQualityController`, routes decoded frames
 * (transferred) to the viewport host, requests a keyframe after gaps
 * (≤ 1/s), and marks frames stale after 500 ms.
 *
 * Owner: stage agent.
 */

import { type StageEmitterInfo } from '@/model';
import { type ViewportHost, type ViewportStats } from '@/viewport';

export interface PixelPreviewState {
  readonly status: 'idle' | 'loading' | 'live' | 'stale' | 'unavailable';
  readonly topo: number | null;
  readonly geom: number | null;
  readonly pixels: number;
  readonly emitters: readonly StageEmitterInfo[];
  /** Prop id → emitter index. */
  readonly emitterOfProp: ReadonlyMap<string, number>;
  /** Effective stream parameters from frame headers ("30 Hz · 1/2 · rgb565", 07 §5.5). */
  readonly effective: string;
  readonly stats: ViewportStats | null;
}

export function usePixelPreview(_host: ViewportHost | null): PixelPreviewState {
  throw new Error('owner: stage agent');
}
