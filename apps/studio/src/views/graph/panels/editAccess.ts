/**
 * Shared plumbing of the node editor panels: why edits are refused right now
 * (Show mode, show lock, read-only library graph), the document graph an edit
 * is expressed against, and sending local edits / ready engine commands as one
 * envelope with failures reported (07 §4.1 principle 4).
 *
 * Owner: panels agent.
 */

import { useStore } from 'zustand';

import { type GraphDoc, type GraphTarget, type LocalEdit, readGraphAt } from '@/model';
import { type Command } from '@/net';
import { hasPermission, reportFailure, type ShellServices, useMode, useServices } from '@/shell';

import { applyGraphEdits } from '../commands/graphEdits';

export const SHOW_MODE_REASON = 'Show mode: graph structure and stored params are edited in Edit mode.';
export const SHOW_LOCK_REASON = 'The show is locked: edits are refused until an admin unlocks it.';
export const OFFLINE_REASON = 'Not connected to the engine.';

const NO_PERMISSIONS: readonly string[] = [];

/**
 * Why document edits of the graph editor are disabled, or null when they are
 * allowed: Show mode, an engaged show lock without the `show_lock` permission,
 * then the editor's own read-only reason (linked library graph).
 */
export function useEditBlock(readOnlyReason: string | null = null): string | null {
  const services = useServices();
  const mode = useMode();
  const locked = useStore(services.store, (s) => (s.status.engine?.show_lock ?? null) !== null);
  const permissions = useStore(services.store, (s) => s.conn.session?.permissions ?? NO_PERMISSIONS);
  if (mode === 'show') return SHOW_MODE_REASON;
  if (locked && !hasPermission(permissions, 'show_lock')) return SHOW_LOCK_REASON;
  return readOnlyReason;
}

/** The document graph `target.root` as currently viewed (edits are expressed against it). */
export function outerGraph(services: ShellServices, target: GraphTarget): GraphDoc | null {
  return readGraphAt(services.store.getState().doc.view, { root: target.root, chain: [] })?.graph ?? null;
}

/** Sends `edits` on `target` as one undo entry. Resolves false (already reported) on failure. */
export async function sendEdits(
  services: ShellServices,
  target: GraphTarget,
  edits: readonly LocalEdit[],
  label: string,
): Promise<boolean> {
  const outer = outerGraph(services, target);
  if (outer === null) {
    services.toasts.push({ severity: 'warn', message: `${label}: the graph no longer exists.`, key: 'graph:gone' });
    return false;
  }
  return applyGraphEdits(services, target, outer, edits, label);
}

/** Sends ready `Command` JSON (quick-fixes, graph ops) as one envelope labelled `label`. */
export async function sendCommands(services: ShellServices, commands: readonly Command[], label: string): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: ${OFFLINE_REASON}`, key: 'edit:offline' });
    return false;
  }
  try {
    await sync.submit({ commands, label });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}

/** Fresh entity id for client-minted documents (presets, nodes). */
export function mintId(): string {
  return crypto.randomUUID();
}
