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

import { createOutputStore, type OutputUi, type OutputUiStore } from './outputStore';

const stores = new WeakMap<ShellServices, OutputUiStore>();

export function outputStoreFor(services: ShellServices): OutputUiStore {
  let s = stores.get(services);
  if (s === undefined) {
    s = createOutputStore();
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
      services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'output:offline' });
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
