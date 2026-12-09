/**
 * Power meters and power health (04 §6.5, 07 §11.6, 07 §17): the per-PSU
 * `power` entries of the `meters` topic (`meters.v1`), the PSUs of the
 * document's power model (`/stage/power`), and the `power_limiting` health
 * issues of `engine.status`. Shell level, because the top bar's power chip,
 * the Output mode power panel and the output-faithful preview all read them.
 *
 * One feed per connection, reference counted. The meters arrive at up to
 * 30 Hz; React is told at most every {@link POWER_NOTIFY_MS} (or at once when
 * a PSU starts or stops limiting), and each PSU keeps its smallest gain over
 * the last second (07 §11.6 "min gain this second").
 */

import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';

import { type EngineClient } from '@/net';

import { useEngine, useServices } from '../services';

/** One PSU's meter (generated `PsuMeterMsg`, normalised: serde writes NaN/∞ as null). */
export interface PsuReading {
  readonly psu: string;
  /** Estimated current before limiting (A). */
  readonly estA: number;
  /** Estimated current after limiting, as sent (A). */
  readonly outA: number;
  /** Smallest gain now, `[0, 1]`. */
  readonly gainMin: number;
  /** The limiter is reducing this PSU's output (never for an estimate-only PSU). */
  readonly limiting: boolean;
  /** Estimated power before limiting (W). */
  readonly estW: number;
}

/** A PSU's meter with its smallest gain over the last second. */
export interface PsuMeterView extends PsuReading {
  readonly minGain1s: number;
}

/** A PSU of the document's power model (04 `Psu`). */
export interface PsuDoc {
  readonly id: string;
  readonly name: string;
  readonly voltage_v: number;
  readonly rated_a: number;
  readonly derate: number;
  /** False: estimate-only (meters, never limited). */
  readonly enabled: boolean;
}

/** An injection zone of the document's power model (04 `InjectionZone`). */
export interface ZoneDoc {
  readonly id: string;
  readonly name: string;
  readonly psu: string;
  readonly max_a: number | null;
}

/** The document's power model (`/stage/power`), the parts the Studio shows. */
export interface PowerModelDoc {
  readonly psus: readonly PsuDoc[];
  readonly zones: readonly ZoneDoc[];
}

/** React is notified at most this often while nothing changes state (ms). */
export const POWER_NOTIFY_MS = 250;
/** Window of the per-PSU minimum gain (ms). */
export const MIN_GAIN_WINDOW_MS = 1000;

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);
const finite = (x: unknown, fallback = 0): number => (typeof x === 'number' && Number.isFinite(x) ? x : fallback);

/**
 * The `power` entries of an untrusted `meters` notification (`[]` when it
 * carries none, e.g. a project without PSUs); null when it is not a meters message.
 */
export function parsePowerMeters(v: unknown): PsuReading[] | null {
  if (!isRec(v)) return null;
  const raw = v['power'];
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) return null;
  return raw.flatMap((m: unknown) => {
    if (!isRec(m) || typeof m['psu'] !== 'string') return [];
    return [
      {
        psu: m['psu'],
        estA: Math.max(0, finite(m['est_a'])),
        outA: Math.max(0, finite(m['out_a'])),
        gainMin: Math.min(1, Math.max(0, finite(m['gain_min'], 1))),
        limiting: m['limiting'] === true,
        estW: Math.max(0, finite(m['est_w'])),
      },
    ];
  });
}

/** The PSUs and zones of an untrusted `/stage` mirror (`stage.power`); empty when absent. */
export function readPowerModel(stage: unknown): PowerModelDoc {
  const power = isRec(stage) ? stage['power'] : undefined;
  if (!isRec(power)) return EMPTY_MODEL;
  const psus = (Array.isArray(power['psus']) ? (power['psus'] as unknown[]) : []).flatMap((p) => {
    if (!isRec(p) || typeof p['id'] !== 'string') return [];
    return [
      {
        id: p['id'],
        name: typeof p['name'] === 'string' && p['name'] !== '' ? p['name'] : p['id'],
        voltage_v: finite(p['voltage_v']),
        rated_a: finite(p['rated_a']),
        derate: finite(p['derate'], 1),
        enabled: p['enabled'] !== false,
      },
    ];
  });
  const zones = (Array.isArray(power['zones']) ? (power['zones'] as unknown[]) : []).flatMap((z) => {
    if (!isRec(z) || typeof z['id'] !== 'string' || typeof z['psu'] !== 'string') return [];
    const max = z['max_a'];
    return [
      {
        id: z['id'],
        name: typeof z['name'] === 'string' && z['name'] !== '' ? z['name'] : z['id'],
        psu: z['psu'],
        max_a: typeof max === 'number' && Number.isFinite(max) ? max : null,
      },
    ];
  });
  return psus.length === 0 && zones.length === 0 ? EMPTY_MODEL : { psus, zones };
}

const EMPTY_MODEL: PowerModelDoc = { psus: [], zones: [] };

/** The usable current of a PSU (`rated_a · derate`, A); 0 when its rating is not valid. */
export function psuBudgetA(p: PsuDoc): number {
  const a = p.rated_a * p.derate;
  return Number.isFinite(a) && a > 0 ? a : 0;
}

/** PSU ids with an active `power_limiting` health issue in an untrusted `EngineStatus`. */
export function powerLimitingPsus(status: unknown): ReadonlySet<string> {
  const issues = isRec(status) ? status['health_issues'] : undefined;
  if (!Array.isArray(issues)) return NO_PSUS;
  const out = new Set<string>();
  for (const i of issues as unknown[]) {
    if (isRec(i) && i['kind'] === 'power_limiting' && typeof i['psu'] === 'string') out.add(i['psu']);
  }
  return out.size === 0 ? NO_PSUS : out;
}

const NO_PSUS: ReadonlySet<string> = new Set();

/** The latest power meters of one connection; shared by every view that shows them. */
export class PowerFeed {
  private psus: readonly PsuMeterView[] = [];
  private history = new Map<string, { t: number; g: number }[]>();
  private lastNotify = Number.NEGATIVE_INFINITY;
  private refs = 0;
  private off: (() => void) | null = null;
  private readonly listeners = new Set<() => void>();

  private readonly client: Pick<EngineClient, 'subscribe' | 'onNotification'>;
  private readonly now: () => number;

  constructor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>, now: () => number = () => performance.now()) {
    this.client = client;
    this.now = now;
    // Listen from the start, subscribed or not: the `meters` subscription is shared (refcounted
    // per topic) with the Perform strips, and a message delivered before this feed subscribes
    // (e.g. the snapshot the first subscriber got) still reaches it.
    client.onNotification((method, params) => {
      if (method === 'meters') this.ingest(params);
    });
  }

  /** Starts the subscription on the first holder; returns the release function. */
  retain(): () => void {
    this.refs += 1;
    if (this.refs === 1) this.off = this.client.subscribe({ topic: 'meters' });
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.refs -= 1;
      if (this.refs === 0) {
        this.off?.();
        this.off = null;
      }
    };
  }

  /** Takes one `meters` notification. */
  ingest(params: unknown): void {
    const read = parsePowerMeters(params);
    if (read === null) return;
    const t = this.now();
    const next = read.map((m) => {
      const h = (this.history.get(m.psu) ?? []).filter((s) => t - s.t < MIN_GAIN_WINDOW_MS);
      h.push({ t, g: m.gainMin });
      this.history.set(m.psu, h);
      return { ...m, minGain1s: h.reduce((g, s) => Math.min(g, s.g), 1) };
    });
    for (const id of [...this.history.keys()]) {
      if (!read.some((m) => m.psu === id)) this.history.delete(id);
    }
    // Throttled, except when the set of PSUs or a limiting flag changes.
    const changed =
      next.length !== this.psus.length ||
      next.some((m, i) => {
        const prev = this.psus[i];
        return m.psu !== prev?.psu || m.limiting !== prev.limiting;
      });
    if (changed || t - this.lastNotify >= POWER_NOTIFY_MS) {
      this.lastNotify = t;
      this.set(next);
    }
  }

  snapshot = (): readonly PsuMeterView[] => this.psus;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  private set(psus: readonly PsuMeterView[]): void {
    if (psus.length === 0 && this.psus.length === 0) return;
    this.psus = psus;
    for (const l of this.listeners) l();
  }
}

const feeds = new WeakMap<object, PowerFeed>();

/** The power feed of `client` (created on first use). */
export function powerFeedFor(client: Pick<EngineClient, 'subscribe' | 'onNotification'>): PowerFeed {
  let feed = feeds.get(client);
  if (feed === undefined) {
    feed = new PowerFeed(client);
    feeds.set(client, feed);
  }
  return feed;
}

export interface PowerState {
  /** The engine serves meters (`meters.v1`). */
  readonly available: boolean;
  /** The connection is not live: the meters are frozen (07 §4.2). */
  readonly stale: boolean;
  /** The document's PSUs and zones. */
  readonly model: PowerModelDoc;
  /** The latest meter of every PSU of the output plan (document order). */
  readonly meters: readonly PsuMeterView[];
  /** PSUs with an active `power_limiting` health issue (sustained limiting, 01 §17.3). */
  readonly issues: ReadonlySet<string>;
}

const NO_METERS: readonly PsuMeterView[] = [];
const noop = (): (() => void) => () => undefined;

/** Power meters, model and issues of the current connection. */
export function usePower(): PowerState {
  const { store } = useServices();
  const negotiated = useStore(store, (s) => s.conn.session?.features.includes('meters.v1') === true);
  const live = useStore(store, (s) => s.conn.state.kind === 'live');
  const stage = useStore(store, (s) => s.doc.view['stage']);
  const status = useStore(store, (s) => s.status.engine);
  const client = useEngine().connection?.client ?? null;
  const model = useMemo(() => readPowerModel(stage), [stage]);
  // Only a document with PSUs subscribes to the meters here: the shell (top bar) is always
  // mounted, and a project without a power model has no power meters to show.
  const wanted = model.psus.length > 0;
  const shared = negotiated && client !== null ? powerFeedFor(client) : null;
  const feed = wanted ? shared : null;
  useEffect(() => (feed === null ? undefined : feed.retain()), [feed]);
  const meters = useSyncExternalStore(
    feed?.subscribe ?? noop,
    feed?.snapshot ?? (() => NO_METERS),
    feed?.snapshot ?? (() => NO_METERS),
  );
  // Issues are only current while the session is up.
  const issues = useMemo(() => (live ? powerLimitingPsus(status) : NO_PSUS), [live, status]);
  return useMemo(
    () => ({ available: feed !== null, stale: !live, model, meters: feed === null ? NO_METERS : meters, issues }),
    [feed, live, model, meters, issues],
  );
}
