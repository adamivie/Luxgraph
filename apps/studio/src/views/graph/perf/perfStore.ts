/**
 * The window's perf overlay (07 §8.8 R9, M1c-C1 X5): on/off state (remembered
 * in `graph.perfOverlay`), the `telemetry.layout` it maps through and the
 * `telemetry_frames` stream it folds. The stream is open only while the
 * overlay is on and the editor shows a graph with running instances: 10 Hz,
 * `nodes: true`, the edited graph's instances, `max_nodes` 64.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { useEffect, useMemo, useSyncExternalStore } from 'react';

import { type EntityId, type GraphTarget } from '@/model';
import { type StreamFrameMsg, type StreamLease, type StreamSpec } from '@/net';
import { decodeTelemetryFrames, isTelemetryError, type TelemetryMessage } from '@/preview';
import { parseBool, type Prefs, type ShellServices, useEngine, useServices } from '@/shell';

import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { graphStoreFor } from '../graphContext';
import { instanceJson } from '../panels/graphNavigation';
import {
  EMPTY_PERF_VIEW,
  parsePerfLayout,
  PerfAggregator,
  type PerfLayout,
  type PerfScope,
  type PerfView,
  scopeInstances,
} from './perfModel';

export const PERF_OVERLAY_PREF = 'graph.perfOverlay';
export const PERF_RATE_HZ = 10;
export const PERF_MAX_NODES = 64;
/** How often the overlay re-renders (the EWMA keeps folding every frame). */
export const PERF_PUBLISH_MS = 250;

/** The engine side of the overlay (a connection, or a fake in tests). */
export interface PerfTransport {
  requestLayout(): Promise<unknown>;
  /** Layout pushes (`telemetry.layout` topic notifications). */
  onLayout(fn: (layout: unknown) => void): () => void;
  openFrames(spec: StreamSpec, onPayload: (payload: Uint8Array) => void): { release(): void };
}

export interface PerfTimers {
  setInterval(fn: () => void, ms: number): unknown;
  clearInterval(handle: unknown): void;
}

const realTimers: PerfTimers = {
  setInterval: (fn, ms) => setInterval(fn, ms),
  clearInterval: (h) => {
    clearInterval(h as ReturnType<typeof setInterval>);
  },
};

export interface PerfState {
  readonly enabled: boolean;
  /** The engine negotiated `telemetry.frames.v1`. */
  readonly available: boolean;
  readonly view: PerfView;
}

export function telemetrySpec(instances: readonly number[]): StreamSpec {
  return {
    kind: 'telemetry_frames',
    rate_hz: PERF_RATE_HZ,
    params: { nodes: true, instances: [...instances], max_nodes: PERF_MAX_NODES },
  };
}

export class PerfHub {
  private readonly prefs: Pick<Prefs, 'get' | 'set'> | null;
  private readonly timers: PerfTimers;
  private readonly agg = new PerfAggregator();
  private transport: PerfTransport | null = null;
  private available = false;
  private enabled: boolean;
  private scope: PerfScope | null = null;
  private layout: PerfLayout | null = null;
  private layoutGen = 0;
  private unLayout: (() => void) | null = null;
  private lease: { release(): void } | null = null;
  private leaseKey = '';
  private timer: unknown = null;
  private dirty = false;
  private state: PerfState;
  private readonly listeners = new Set<() => void>();

  constructor(opts: { prefs?: Pick<Prefs, 'get' | 'set'> | null; timers?: PerfTimers } = {}) {
    this.prefs = opts.prefs ?? null;
    this.timers = opts.timers ?? realTimers;
    this.enabled = this.prefs?.get(PERF_OVERLAY_PREF, parseBool, false) ?? false;
    this.state = { enabled: this.enabled, available: false, view: EMPTY_PERF_VIEW };
  }

  readonly subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };

  readonly getSnapshot = (): PerfState => this.state;

  /** Connects (or disconnects, null) the engine; `available` is the negotiated feature. */
  attach(transport: PerfTransport | null, available: boolean): void {
    if (transport === this.transport && available === this.available) return;
    this.stop();
    this.transport = transport;
    this.available = available;
    this.agg.reset();
    this.sync();
  }

  setScope(scope: PerfScope | null): void {
    const key = (s: PerfScope | null): string => JSON.stringify(s);
    if (key(scope) === key(this.scope)) return;
    if (scope?.graph !== this.scope?.graph) this.agg.reset();
    this.scope = scope;
    this.sync();
  }

  setEnabled(on: boolean): void {
    if (on === this.enabled) return;
    this.enabled = on;
    this.prefs?.set(PERF_OVERLAY_PREF, on);
    if (!on) this.agg.reset();
    this.sync();
  }

  toggle(): void {
    this.setEnabled(!this.enabled);
  }

  /** Folds one `telemetry_frames` message (the stream listener; tests call it directly). */
  ingest(msg: TelemetryMessage): void {
    this.agg.ingest(msg);
    this.dirty = true;
  }

  /** Publishes the current view (the throttle timer; tests call it directly). */
  flush(): void {
    if (!this.dirty) return;
    this.dirty = false;
    this.publish();
  }

  setLayout(raw: unknown): void {
    const layout = parsePerfLayout(raw);
    if (layout === null) return;
    this.layout = layout;
    this.agg.setLayout(layout);
    this.reconcileStream();
    this.dirty = true;
  }

  dispose(): void {
    this.stop();
    this.listeners.clear();
  }

  private active(): boolean {
    return this.enabled && this.available && this.transport !== null && this.scope !== null;
  }

  private sync(): void {
    if (!this.active()) {
      this.stop();
      this.publish();
      return;
    }
    const t = this.transport;
    if (t !== null && this.unLayout === null) {
      const gen = ++this.layoutGen;
      this.unLayout = t.onLayout((raw) => {
        if (gen === this.layoutGen) this.setLayout(raw);
      });
      t.requestLayout().then(
        (raw) => {
          if (gen === this.layoutGen) this.setLayout(raw);
        },
        () => undefined,
      );
      this.timer = this.timers.setInterval(() => {
        this.flush();
      }, PERF_PUBLISH_MS);
    }
    this.reconcileStream();
    this.publish();
  }

  private reconcileStream(): void {
    const t = this.transport;
    const scope = this.scope;
    if (!this.active() || t === null || scope === null) return;
    const idx = scopeInstances(this.layout, scope)
      .map((i) => i.idx)
      .sort((a, b) => a - b);
    const key = idx.join(',');
    if (key === this.leaseKey && (this.lease !== null || idx.length === 0)) return;
    this.lease?.release();
    this.lease = null;
    this.leaseKey = key;
    if (idx.length === 0) return;
    this.lease = t.openFrames(telemetrySpec(idx), (payload) => {
      const msg = decodeTelemetryFrames(payload);
      if (!isTelemetryError(msg)) this.ingest(msg);
    });
  }

  private stop(): void {
    this.layoutGen += 1;
    this.unLayout?.();
    this.unLayout = null;
    this.lease?.release();
    this.lease = null;
    this.leaseKey = '';
    this.layout = null;
    this.agg.setLayout(null);
    if (this.timer !== null) this.timers.clearInterval(this.timer);
    this.timer = null;
  }

  private publish(): void {
    const view = this.active() && this.scope !== null ? this.agg.view(this.scope) : EMPTY_PERF_VIEW;
    this.state = { enabled: this.enabled, available: this.available, view };
    for (const fn of this.listeners) fn();
  }
}

const hubs = new WeakMap<ShellServices, PerfHub>();

export function perfHubFor(services: ShellServices): PerfHub {
  let h = hubs.get(services);
  if (h === undefined) {
    h = new PerfHub({ prefs: services.prefs });
    hubs.set(services, h);
  }
  return h;
}

/** The perf transport of an engine connection (kind-7 frames are routed to main). */
export function connectionPerfTransport(client: {
  request: (method: string, params: unknown) => Promise<unknown>;
  subscribe: (spec: { topic: string }) => () => void;
  onNotification: (fn: (method: string, params: unknown) => void) => () => void;
  openStream: (spec: StreamSpec, listener?: (f: StreamFrameMsg) => void) => StreamLease;
}): PerfTransport {
  return {
    requestLayout: () => client.request('telemetry.layout', {}),
    onLayout: (fn) => {
      const unsub = client.subscribe({ topic: 'telemetry.layout' });
      const unNote = client.onNotification((method, params) => {
        if (method === 'telemetry.layout') fn(params);
      });
      return () => {
        unNote();
        unsub();
      };
    },
    openFrames: (spec, onPayload) => {
      const lease = client.openStream(spec, (f) => {
        if (f.kind === 7) onPayload(new Uint8Array(f.buffer, f.offset, f.length));
      });
      return {
        release: () => {
          lease.release();
        },
      };
    },
  };
}

const NO_CHAIN: readonly EntityId[] = [];

/** Drives the window's overlay for the editor's target (GraphMode). */
export function usePerfTelemetry(target: GraphTarget | null): PerfState {
  const services = useServices();
  const hub = perfHubFor(services);
  const client = useEngine().connection?.client ?? null;
  const available = useGraphFeature(GRAPH_FEATURES.telemetryFrames);
  const store = graphStoreFor(services);
  const transport = useMemo(() => (client === null ? null : connectionPerfTransport(client)), [client]);
  useEffect(() => {
    hub.attach(transport, available);
  }, [hub, transport, available]);

  const graph = target?.root ?? null;
  const chainKey = (target?.chain ?? NO_CHAIN).join('>');
  useEffect(() => {
    if (graph === null) {
      hub.setScope(null);
      return;
    }
    const chain = chainKey === '' ? NO_CHAIN : chainKey.split('>');
    const sync = (): void => {
      hub.setScope({ graph, chain, owner: instanceJson(store.getState().focusedInstance) });
    };
    sync();
    return store.subscribe((s, prev) => {
      if (s.focusedInstance !== prev.focusedInstance) sync();
    });
  }, [hub, graph, chainKey, store]);

  return useSyncExternalStore(hub.subscribe, hub.getSnapshot, hub.getSnapshot);
}

/** The overlay state without driving it (node cards, toolbar chip). */
export function usePerfState(): PerfState {
  const hub = perfHubFor(useServices());
  return useSyncExternalStore(hub.subscribe, hub.getSnapshot, hub.getSnapshot);
}
