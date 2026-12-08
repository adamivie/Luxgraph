/**
 * Clip state hook (07 §13.3): when the engine negotiated `clips.v1` (B10) it
 * subscribes to `clips.state` and exposes the playing / queued slot per
 * track, with `launch` / `stop` calling `clip.launch` / `clip.stop`. Without
 * the feature the grid still shows the document's slots, but launching is
 * disabled with a reason (never a silent no-op).
 *
 * Owner: design agent.
 */

import { useCallback, useMemo, useSyncExternalStore } from 'react';

import { type ClipLaunchParams, type ClipStopParams, type TrackClipState } from '@/model';
import { type EngineClient } from '@/net';
import { reportFailure, useEngine, useServices } from '@/shell';

import { useEngineFeature } from './engineFeatures';

export interface ClipStateApi {
  readonly available: boolean;
  /** Why launching is unavailable (shown as the disabled reason), or null. */
  readonly unavailableReason: string | null;
  readonly tracks: ReadonlyMap<string, TrackClipState>;
  readonly launch: (track: string, slot: number) => void;
  /** Stops one track, or every track when `track` is absent. */
  readonly stop: (track?: string) => void;
}

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);
const slot = (v: unknown): number | null => (typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : null);

/** Parses an untrusted `clips.state` notification into a map; null when malformed. */
export function parseClipsState(v: unknown): ReadonlyMap<string, TrackClipState> | null {
  if (!isRec(v) || !Array.isArray(v['tracks'])) return null;
  const out = new Map<string, TrackClipState>();
  for (const t of v['tracks'] as unknown[]) {
    if (!isRec(t) || typeof t['track'] !== 'string') continue;
    out.set(t['track'], { track: t['track'], playing: slot(t['playing']), queued: slot(t['queued']) });
  }
  return out;
}

const EMPTY: ReadonlyMap<string, TrackClipState> = new Map();

/** The clip state of one connection, shared by every view (reference counted). */
export class ClipsFeed {
  private snap: ReadonlyMap<string, TrackClipState> = EMPTY;
  private readonly listeners = new Set<() => void>();
  private refs = 0;
  private off: (() => void) | null = null;

  private readonly client: Pick<EngineClient, 'subscribe' | 'onNotification'>;

  constructor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>) {
    this.client = client;
  }

  readonly subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    const release = this.retain();
    return () => {
      this.listeners.delete(cb);
      release();
    };
  };

  readonly getSnapshot = (): ReadonlyMap<string, TrackClipState> => this.snap;

  private retain(): () => void {
    this.refs += 1;
    if (this.refs === 1) {
      const offNote = this.client.onNotification((method, params) => {
        if (method === 'clips.state') this.ingest(params);
      });
      const unsubscribe = this.client.subscribe({ topic: 'clips.state' });
      this.off = () => {
        offNote();
        unsubscribe();
      };
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.refs -= 1;
      if (this.refs === 0) {
        this.off?.();
        this.off = null;
        this.snap = EMPTY;
      }
    };
  }

  ingest(params: unknown): void {
    const next = parseClipsState(params);
    if (next === null) return;
    this.snap = next;
    for (const l of [...this.listeners]) l();
  }
}

const feeds = new WeakMap<object, ClipsFeed>();

export function clipsFeedFor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>): ClipsFeed {
  let feed = feeds.get(client);
  if (feed === undefined) {
    feed = new ClipsFeed(client);
    feeds.set(client, feed);
  }
  return feed;
}

const noSubscribe = (): (() => void) => () => undefined;
const emptySnapshot = (): ReadonlyMap<string, TrackClipState> => EMPTY;

export function useClipState(): ClipStateApi {
  const services = useServices();
  const negotiated = useEngineFeature('clips.v1');
  const client = useEngine().connection?.client ?? null;
  const feed = negotiated && client !== null ? clipsFeedFor(client) : null;
  const tracks = useSyncExternalStore(
    feed?.subscribe ?? noSubscribe,
    feed?.getSnapshot ?? emptySnapshot,
    feed?.getSnapshot ?? emptySnapshot,
  );

  const launch = useCallback(
    (track: string, at: number) => {
      if (client === null || !negotiated) return;
      const params: ClipLaunchParams = { track, slot: at };
      client.request('clip.launch', params).catch((err: unknown) => {
        reportFailure(services.toasts, err, 'Launch clip');
      });
    },
    [client, negotiated, services.toasts],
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
    () => ({ available: negotiated && client !== null, unavailableReason, tracks, launch, stop }),
    [negotiated, client, unavailableReason, tracks, launch, stop],
  );
}
