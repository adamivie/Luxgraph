/**
 * Show lock hook (07 §14, 01 §14.4): reads `ShowLockInfo` from
 * `engine.status`, sets it with `sys.config.set {show_lock}` (admin only,
 * permission `sys.config`); while locked, operators get the lock banner and
 * edits are refused by the engine (`ShowLocked`, exit test 7). Clients that
 * hold the `show_lock` permission keep editing.
 *
 * Owner: design agent.
 */

import { useCallback, useMemo } from 'react';
import { useStore } from 'zustand';

import { type ShowLockInfo, type SysConfigSetParams } from '@/model';
import { hasPermission, reportFailure, useServices, useShowLockState } from '@/shell';

export interface ShowLockApi {
  readonly lock: ShowLockInfo | null;
  /** The session may engage / release the lock now (`sys.config`, connected). */
  readonly canToggle: boolean;
  /** The session holds `sys.config` (an admin), connected or not: offline it keeps a disabled toggle. */
  readonly admin: boolean;
  /** The session edits through an engaged lock (`show_lock` permission). */
  readonly exempt: boolean;
  /** Engages or releases the lock; failures are toasts. Resolves true on success. */
  readonly setLocked: (locked: boolean) => Promise<boolean>;
}

const NO_PERMISSIONS: readonly string[] = [];

export function useShowLock(): ShowLockApi {
  const services = useServices();
  const { lock, exempt } = useShowLockState();
  const live = useStore(services.store, (s) => s.conn.state.kind === 'live');
  const permissions = useStore(services.store, (s) => s.conn.session?.permissions ?? NO_PERMISSIONS);
  const admin = hasPermission(permissions, 'sys.config');
  const canToggle = live && admin;

  const setLocked = useCallback(
    async (locked: boolean): Promise<boolean> => {
      const label = locked ? 'Lock show' : 'Unlock show';
      const client = services.host.connection?.client;
      if (client === undefined) {
        services.toasts.push({
          severity: 'warn',
          message: `${label}: not connected to the engine.`,
          key: 'edit:offline',
        });
        return false;
      }
      const params: SysConfigSetParams = { show_lock: locked };
      try {
        await client.request('sys.config.set', params);
        return true;
      } catch (err) {
        reportFailure(services.toasts, err, label);
        return false;
      }
    },
    [services],
  );

  return useMemo(() => ({ lock, canToggle, admin, exempt, setLocked }), [lock, canToggle, admin, exempt, setLocked]);
}
