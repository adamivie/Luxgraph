/**
 * Patch data hook (09 §C): `patch.summary {detail: true}` refreshed on
 * `doc.patch` touching `stage.controllers` / `stage.props` and on `devices`
 * changes (debounced 100 ms), `patch.guardrails`, and the live `devices`
 * topic; derives `ControllerPatchModel`s with `controllerPatchModels`.
 *
 * One store per window (`patchDataFor(services)`) shared by Output mode and
 * the port inspector the shell renders outside it. It works only while a view
 * reads it: the first subscriber starts the `devices` subscription and the
 * fetches, the last one stops them. Requests are latest-wins.
 *
 * Owner: patch agent.
 */

import { useMemo, useSyncExternalStore } from 'react';

import {
  type DeviceHealthInfo,
  type DeviceHealthReason,
  type DeviceHealthState,
  type PatchGuardrailsResult,
  type PatchSummaryResult,
} from '@/gen/proto';
import { type ControllerPatchModel, controllerPatchModels } from '@/model';
import { LuxRpcError } from '@/net';
import { type ShellServices, useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';

export interface PatchData {
  readonly status: 'loading' | 'ready' | 'unavailable';
  readonly summary: PatchSummaryResult | null;
  readonly guardrails: PatchGuardrailsResult | null;
  readonly devices: readonly DeviceHealthInfo[];
  readonly controllers: readonly ControllerPatchModel[];
}

/** The fetched part of `PatchData` (controllers are derived per render from the document view). */
export interface PatchSnapshot {
  readonly status: PatchData['status'];
  readonly summary: PatchSummaryResult | null;
  readonly guardrails: PatchGuardrailsResult | null;
  readonly devices: ReadonlyMap<string, DeviceHealthInfo>;
  /** `devices.armed` as last reported (null before the first message). */
  readonly armed: boolean | null;
}

const STATES: readonly DeviceHealthState[] = [
  'Disabled',
  'Unknown',
  'Online',
  'Degraded',
  'Offline',
  'Stale',
  'SendOnly',
];

function rec(v: unknown): Record<string, unknown> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

function num(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function str(v: unknown, fallback: string): string {
  return typeof v === 'string' ? v : fallback;
}

function reason(v: unknown): DeviceHealthReason | null {
  if (v === 'Overrun') return 'Overrun';
  const r = rec(v);
  if (r !== null && typeof r['SendErrors'] === 'string') return { SendErrors: r['SendErrors'] };
  return null;
}

/** One `devices` record with the defaults of the fields an older engine leaves out; null when unusable. */
export function parseDeviceRecord(v: unknown): DeviceHealthInfo | null {
  const r = rec(v);
  if (r === null || typeof r['device'] !== 'string') return null;
  const state = r['state'];
  if (typeof state !== 'string' || !(STATES as readonly string[]).includes(state)) return null;
  const reasons = Array.isArray(r['reasons'])
    ? (r['reasons'] as unknown[]).map(reason).filter((x): x is DeviceHealthReason => x !== null)
    : [];
  return {
    device: r['device'],
    name: str(r['name'], r['device']),
    protocol: str(r['protocol'], ''),
    dest: str(r['dest'], ''),
    state: state as DeviceHealthState,
    reasons,
    pps: num(r['pps']),
    bps: num(r['bps']),
    fps: num(r['fps']),
    errors_per_s: num(r['errors_per_s']),
    eagain_drops: num(r['eagain_drops']) ?? 0,
    late_frames: num(r['late_frames']) ?? 0,
    packets: num(r['packets']) ?? 0,
    rtt_ms: num(r['rtt_ms']),
    last_send_ms_ago: num(r['last_send_ms_ago']),
  };
}

/** Plain text of a health reason. */
export function reasonText(r: DeviceHealthReason): string {
  return r === 'Overrun' ? 'Overrun: frames dropped or late' : `Send errors: ${r.SendErrors}`;
}

const DEBOUNCE_MS = 100;

const EMPTY: PatchSnapshot = { status: 'loading', summary: null, guardrails: null, devices: new Map(), armed: null };

/** The per-window patch data source. */
export class PatchDataStore {
  private snap: PatchSnapshot = EMPTY;
  private readonly listeners = new Set<() => void>();
  private stop: (() => void) | null = null;
  private generation = 0;

  private readonly services: ShellServices;

  constructor(services: ShellServices) {
    this.services = services;
  }

  readonly get = (): PatchSnapshot => this.snap;

  readonly subscribe = (l: () => void): (() => void) => {
    this.listeners.add(l);
    if (this.listeners.size === 1) this.start();
    return () => {
      this.listeners.delete(l);
      if (this.listeners.size === 0) {
        this.stop?.();
        this.stop = null;
      }
    };
  };

  /** Fetches summary and guardrails now (after an edit the caller knows about). */
  readonly refresh = (): void => {
    void this.fetch();
  };

  private set(patch: Partial<PatchSnapshot>): void {
    this.snap = { ...this.snap, ...patch };
    for (const l of this.listeners) l();
  }

  private start(): void {
    const { host, store } = this.services;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const schedule = (): void => {
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        void this.fetch();
      }, DEBOUNCE_MS);
    };

    let conn: unknown = null;
    let offConn: (() => void) | null = null;
    const bind = (): void => {
      const connection = host.getSnapshot().connection;
      if (connection === conn) return;
      conn = connection;
      offConn?.();
      offConn = null;
      if (connection === null) {
        this.set({ ...EMPTY, status: 'unavailable' });
        return;
      }
      const { client } = connection;
      const offNote = client.onNotification((method, params) => {
        if (method !== 'devices') return;
        const p = rec(params);
        const list: unknown = p === null ? params : p['devices'];
        const records = (Array.isArray(list) ? (list as unknown[]) : [list])
          .map(parseDeviceRecord)
          .filter((x): x is DeviceHealthInfo => x !== null);
        const next = new Map(this.snap.devices);
        for (const d of records) next.set(d.device, d);
        const armed = p !== null && typeof p['armed'] === 'boolean' ? p['armed'] : this.snap.armed;
        this.set({ devices: next, armed });
      });
      const unsubscribe = client.subscribe({ topic: 'devices' });
      offConn = () => {
        offNote();
        unsubscribe();
      };
      this.set({ ...EMPTY });
      schedule();
    };
    bind();
    const offHost = host.subscribe(bind);

    // Refetch when the stage, the engine epoch or the diagnostics change.
    let last = store.getState();
    const offStore = store.subscribe((s) => {
      const changed =
        s.doc.view['stage'] !== last.doc.view['stage'] ||
        s.status.engine?.epoch !== last.status.engine?.epoch ||
        s.diag.epoch !== last.diag.epoch ||
        (s.conn.state.kind === 'live') !== (last.conn.state.kind === 'live');
      last = s;
      if (changed) schedule();
    });

    this.stop = () => {
      if (timer !== null) clearTimeout(timer);
      offHost();
      offStore();
      offConn?.();
      offConn = null;
      conn = null;
      this.generation += 1;
      this.snap = EMPTY;
    };
  }

  private async fetch(): Promise<void> {
    const connection = this.services.host.getSnapshot().connection;
    if (connection === null || this.stop === null) return;
    this.generation += 1;
    const gen = this.generation;
    try {
      const [summary, guardrails] = await Promise.all([
        connection.client.request('patch.summary', { detail: true }),
        connection.client.request('patch.guardrails', {}),
      ]);
      if (gen !== this.generation) return;
      this.set({
        status: 'ready',
        summary: summary as PatchSummaryResult,
        guardrails: guardrails as PatchGuardrailsResult,
      });
    } catch (err) {
      if (gen !== this.generation) return;
      // Not connected yet (or an engine without R18): the views fall back to the document alone.
      if (err instanceof LuxRpcError) this.set({ status: 'unavailable' });
      else throw err;
    }
  }
}

const stores = new WeakMap<ShellServices, PatchDataStore>();

export function patchDataFor(services: ShellServices): PatchDataStore {
  let s = stores.get(services);
  if (s === undefined) {
    s = new PatchDataStore(services);
    stores.set(services, s);
  }
  return s;
}

/** The raw snapshot (devices as a map, `armed`). */
export function usePatchSnapshot(): PatchSnapshot {
  const store = patchDataFor(useServices());
  return useSyncExternalStore(store.subscribe, store.get, store.get);
}

export function usePatchData(): PatchData {
  const snap = usePatchSnapshot();
  const doc = useStageDoc();
  const controllers = useMemo(
    () => controllerPatchModels(doc, snap.summary?.controllers ?? [], snap.devices),
    [doc, snap.summary, snap.devices],
  );
  const devices = useMemo(() => [...snap.devices.values()], [snap.devices]);
  return { status: snap.status, summary: snap.summary, guardrails: snap.guardrails, devices, controllers };
}
