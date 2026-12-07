/**
 * Clip state hook (07 §13.3): subscribes to `clips.state` and exposes the
 * playing / queued slot per track, with `launch` / `stop` calling
 * `clip.launch` / `clip.stop` (B10).
 *
 * Owner: design agent.
 */

import { type TrackClipState } from '@/model';

export interface ClipStateApi {
  readonly available: boolean;
  readonly tracks: ReadonlyMap<string, TrackClipState>;
  readonly launch: (track: string, slot: number) => void;
  readonly stop: (track?: string) => void;
}

export function useClipState(): ClipStateApi {
  throw new Error('owner: design agent');
}
