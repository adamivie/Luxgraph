/**
 * Per-window Output state shared by Output mode and the port inspector the
 * shell renders outside it: the Output UI store, engine requests that report
 * their own failures, and patch edits through `EngineSync`.
 *
 * Owner: patch agent.
 */

import { useStore } from 'zustand';

import { type PatchEdit } from '@/model';
import { reportFailure, type ShellServices, useServices } from '@/shell';

import { stageStoreFor } from '../stage/stageContext';
import { createOutputStore, type OutputUi, type OutputUiStore } from './outputStore';

const stores = new WeakMap<ShellServices, OutputUiStore>();

/** Walk pixels sends at most this often (09 C.4: scrubbing must not flood the engine). */
const WALK_MIN_INTERVAL_MS = 1000 / 15;

/**
 * Drives walk pixels from the store: every change of `walk` lights that node
 * (`TestPattern::SingleNode` on the prop, full level, throttled to 15 Hz with
 * a trailing send) and mirrors it to the Stage viewport highlight; clearing
 * `walk` stops the overlay.
 */
function driveWalk(services: ShellServices, store: OutputUiStore): void {
  let lastAt = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const send = (walk: OutputUi['walk']): void => {
    lastAt = Date.now();
    if (walk === null) {
      void engineRequest(services, 'output.test_pattern', { on: false }, 'Stop walk', { quiet: true });
      return;
    }
    void engineRequest(
      services,
      'output.test_pattern',
      { target: { prop: walk.prop }, pattern: { kind: 'single_node', k: walk.node }, on: true, level: 1 },
      'Walk pixels',
    );
  };
  store.subscribe((next, prev) => {
    if (next.walk === prev.walk) return;
    stageStoreFor(services).getState().setWalk(next.walk);
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    const wait = WALK_MIN_INTERVAL_MS - (Date.now() - lastAt);
    if (next.walk === null || wait <= 0) send(next.walk);
    else
      timer = setTimeout(() => {
        timer = null;
        send(store.getState().walk);
      }, wait);
  });
}

export function outputStoreFor(services: ShellServices): OutputUiStore {
  let s = stores.get(services);
  if (s === undefined) {
    s = createOutputStore();
    driveWalk(services, s);
    stores.set(services, s);
  }
  return s;
}

export function useOutputStoreApi(): OutputUiStore {
  return outputStoreFor(useServices());
}

export function useOutputUi<T>(selector: (s: OutputUi) => T): T {
  return useStore(useOutputStoreApi(), selector);
}

/**
 * Sends an engine request; failures become a toast (`label: reason`) and
 * resolve `null`, so callers never fake success.
 */
export async function engineRequest<T>(
  services: ShellServices,
  method: string,
  params: unknown,
  label: string,
  opts: { readonly quiet?: boolean } = {},
): Promise<T | null> {
  const connection = services.host.getSnapshot().connection;
  if (connection === null) {
    if (opts.quiet !== true)
      services.toasts.push({
        severity: 'warn',
        message: `${label}: not connected to the engine.`,
        key: 'output:offline',
      });
    return null;
  }
  try {
    return (await connection.client.request(method, params)) as T;
  } catch (err) {
    if (opts.quiet !== true) reportFailure(services.toasts, err, label);
    return null;
  }
}

/** Submits one patch edit as one undo entry with its prediction; resolves whether the engine applied it. */
export async function applyPatch(services: ShellServices, edit: PatchEdit): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({
      severity: 'warn',
      message: `${edit.label}: not connected to the engine.`,
      key: 'output:offline',
    });
    return false;
  }
  try {
    await sync.submit({ commands: edit.commands, label: edit.label, predict: edit.predict });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, edit.label);
    return false;
  }
}
