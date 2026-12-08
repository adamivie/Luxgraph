/**
 * Meters hook (07 §13.2): subscribes to the `meters` topic (D1, M1d) when the
 * engine negotiated `meters.v1`, and exposes the latest levels by strip path.
 * Levels are read, not rendered: `source(path)` is a `MeterSource` the
 * `Meter` widget samples once per animation frame (its own peak hold, 1.5 s),
 * so a 30 Hz meter stream never re-renders React.
 *
 * One feed per connection, reference counted, so every strip shares a single
 * subscription.
 *
 * Owner: design agent.
 */

import { useEffect, useMemo } from 'react';

import { type MeterSource } from '@/design';
import { type MeterLevels, type MetersMsg } from '@/model';
import { type EngineClient } from '@/net';
import { useEngine } from '@/shell';

import { useEngineFeature } from './engineFeatures';

export interface MetersState {
  /** The engine serves meters (`meters.v1`); otherwise strips hide their meters. */
  readonly available: boolean;
  /** Latest levels of a strip (`mixer.tracks.<id>`, `mixer.buses.<id>`), or null. */
  readonly level: (path: string) => MeterLevels | null;
  /** Frame-sampled source for a strip's `Meter`. */
  readonly source: (path: string) => MeterSource;
  /** Frame-sampled master meter, before or after the master inserts / intensity. */
  readonly master: (tap: 'pre' | 'post') => MeterSource;
}

const SILENT = { mean: 0, peak: 0 } as const;

/** Meter path of a track or bus strip (`MeterStrip.path`). */
export const meterPath = {
  track: (id: string): string => `mixer.tracks.${id}`,
  bus: (id: string): string => `mixer.buses.${id}`,
} as const;

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);

function readLevels(v: unknown): MeterLevels | null {
  if (!isRec(v)) return null;
  const mean = v['mean'];
  const peak = v['peak'];
  if (typeof mean !== 'number' || typeof peak !== 'number' || !Number.isFinite(mean) || !Number.isFinite(peak)) {
    return null;
  }
  const c = v['color'];
  const color: readonly [number, number, number] =
    Array.isArray(c) && c.length === 3 && c.every((x) => typeof x === 'number')
      ? [Number(c[0]), Number(c[1]), Number(c[2])]
      : [0, 0, 0];
  return { mean: Math.max(0, mean), peak: Math.max(0, peak), color };
}

/** Parses an untrusted `meters` notification; null when malformed. */
export function parseMetersMsg(v: unknown): MetersMsg | null {
  if (!isRec(v)) return null;
  const pre = readLevels(v['master_pre']);
  const post = readLevels(v['master_post']);
  if (pre === null || post === null || !Array.isArray(v['strips'])) return null;
  const strips = (v['strips'] as unknown[]).flatMap((s) => {
    if (!isRec(s) || typeof s['path'] !== 'string') return [];
    const levels = readLevels(s['levels']);
    return levels === null ? [] : [{ path: s['path'], levels }];
  });
  return { epoch: typeof v['epoch'] === 'number' ? v['epoch'] : 0, strips, master_pre: pre, master_post: post };
}

/** The latest meters of one connection; shared by every strip. */
export class MetersFeed {
  private byPath = new Map<string, MeterLevels>();
  private pre: MeterLevels | null = null;
  private post: MeterLevels | null = null;
  private refs = 0;
  private off: (() => void) | null = null;

  private readonly client: Pick<EngineClient, 'subscribe' | 'onNotification'>;

  constructor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>) {
    this.client = client;
  }

  /** Starts the subscription on the first holder; returns the release function. */
  retain(): () => void {
    this.refs += 1;
    if (this.refs === 1) {
      const offNote = this.client.onNotification((method, params) => {
        if (method === 'meters') this.ingest(params);
      });
      const unsubscribe = this.client.subscribe({ topic: 'meters' });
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
        this.byPath = new Map();
        this.pre = null;
        this.post = null;
      }
    };
  }

  ingest(params: unknown): void {
    const msg = parseMetersMsg(params);
    if (msg === null) return;
    const next = new Map<string, MeterLevels>();
    for (const s of msg.strips) next.set(s.path, s.levels);
    this.byPath = next;
    this.pre = msg.master_pre;
    this.post = msg.master_post;
  }

  level(path: string): MeterLevels | null {
    return this.byPath.get(path) ?? null;
  }

  masterLevel(tap: 'pre' | 'post'): MeterLevels | null {
    return tap === 'pre' ? this.pre : this.post;
  }
}

const feeds = new WeakMap<object, MetersFeed>();

/** The feed of `client` (created on first use). */
export function metersFeedFor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>): MetersFeed {
  let feed = feeds.get(client);
  if (feed === undefined) {
    feed = new MetersFeed(client);
    feeds.set(client, feed);
  }
  return feed;
}

const UNAVAILABLE: MetersState = {
  available: false,
  level: () => null,
  source: () => () => SILENT,
  master: () => () => SILENT,
};

export function useMeters(): MetersState {
  const negotiated = useEngineFeature('meters.v1');
  const client = useEngine().connection?.client ?? null;
  const feed = negotiated && client !== null ? metersFeedFor(client) : null;

  useEffect(() => (feed === null ? undefined : feed.retain()), [feed]);

  return useMemo<MetersState>(() => {
    if (feed === null) return UNAVAILABLE;
    return {
      available: true,
      level: (path) => feed.level(path),
      source: (path) => () => feed.level(path) ?? SILENT,
      master: (tap) => () => feed.masterLevel(tap) ?? SILENT,
    };
  }, [feed]);
}
