/**
 * Clip state hook (07 §12, §13.3): the session grid (playing / queued /
 * stopping slot per track) rides in `live.state.session` (01 §10.6; the sync
 * layer feeds it into the LiveBus, 07 §4.6), so every view reads one model and
 * no extra topic is subscribed. Launching needs the engine's `clips.v1`
 * feature: `launch` / `stop` call `clip.launch` / `clip.stop` (permission
 * `live.launch`; allowed under the show lock), `launchMany` sends several
 * launches in one JSON-RPC batch (07 §12.4 `Ctrl+Enter`). Without the feature
 * the grid still shows the document's slots, but launching is disabled with a
 * reason (never a silent no-op). Refusals are toasts with the engine's message.
 *
 * Owner: design agent.
 */

import { useCallback, useMemo, useSyncExternalStore } from 'react';

import { type ClipLaunchParams, type ClipStopParams } from '@/model';
import { type TrackSession } from '@/state';
import { reportFailure, useEngine, useServices, useSync } from '@/shell';

import { useEngineFeature } from './engineFeatures';

export interface ClipTarget {
  readonly track: string;
  readonly slot: number;
}

export interface ClipStateApi {
  readonly available: boolean;
  /** Why launching is unavailable (shown as the disabled reason), or null. */
  readonly unavailableReason: string | null;
  readonly tracks: ReadonlyMap<string, TrackSession>;
  readonly launch: (track: string, slot: number) => void;
  /** Launches several slots together (one JSON-RPC batch, 07 §12.4). */
  readonly launchMany: (targets: readonly ClipTarget[]) => void;
  /** Stops one track, or every track when `track` is absent. */
  readonly stop: (track?: string) => void;
}

const EMPTY: ReadonlyMap<string, TrackSession> = new Map();
const noSubscribe = (): (() => void) => () => undefined;
const emptySnapshot = (): ReadonlyMap<string, TrackSession> => EMPTY;

export function useClipState(): ClipStateApi {
  const services = useServices();
  const negotiated = useEngineFeature('clips.v1');
  const sync = useSync();
  const client = useEngine().connection?.client ?? null;
  const subscribe = useCallback((cb: () => void) => (sync === null ? noSubscribe() : sync.bus.onSession(cb)), [sync]);
  const snapshot = useCallback(() => (sync === null ? EMPTY : sync.bus.session()), [sync]);
  const tracks = useSyncExternalStore(subscribe, sync === null ? emptySnapshot : snapshot, snapshot);

  const launchMany = useCallback(
    (targets: readonly ClipTarget[]) => {
      if (client === null || !negotiated || targets.length === 0) return;
      const results = targets.map((t) => {
        const params: ClipLaunchParams = { track: t.track, slot: t.slot };
        return client.request('clip.launch', params);
      });
      for (const r of results)
        r.catch((err: unknown) => {
          reportFailure(services.toasts, err, 'Launch clip');
        });
    },
    [client, negotiated, services.toasts],
  );
  const launch = useCallback(
    (track: string, slot: number) => {
      launchMany([{ track, slot }]);
    },
    [launchMany],
  );
  const stop = useCallback(
    (track?: string) => {
      if (client === null || !negotiated) return;
      const params: ClipStopParams = track === undefined ? {} : { track };
      client.request('clip.stop', params).catch((err: unknown) => {
        reportFailure(services.toasts, err, track === undefined ? 'Stop all clips' : 'Stop clip');
      });
    },
    [client, negotiated, services.toasts],
  );

  const unavailableReason =
    client === null
      ? 'Not connected to the engine.'
      : negotiated
        ? null
        : 'This engine does not support clip launching yet (clips.v1).';

  return useMemo(
    () => ({ available: negotiated && client !== null, unavailableReason, tracks, launch, launchMany, stop }),
    [negotiated, client, unavailableReason, tracks, launch, launchMany, stop],
  );
}
