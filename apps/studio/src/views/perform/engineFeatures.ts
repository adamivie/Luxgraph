/**
 * Negotiated protocol features (01 §10.1 `session.hello.features`): Perform
 * uses the optional mixer surfaces only when the engine advertises them, so a
 * Studio never subscribes to a topic or calls a method the engine it is
 * talking to does not serve.
 *
 * - `meters.v1`: the `meters` topic (D1, M1d mixer meters).
 * - `clips.v1`: `clip.launch` / `clip.stop` and the session grid in `live.state` (B10).
 *
 * Owner: design agent.
 */

import { useStore } from 'zustand';

import { useServices } from '@/shell';

export type PerformFeature = 'meters.v1' | 'clips.v1';

/** True while the current session negotiated `feature`. */
export function useEngineFeature(feature: PerformFeature): boolean {
  const { store } = useServices();
  return useStore(store, (s) => s.conn.session?.features.includes(feature) === true);
}

/** True while the connection is live (data is current, not stale). */
export function useLive(): boolean {
  const { store } = useServices();
  return useStore(store, (s) => s.conn.state.kind === 'live');
}
