/**
 * Show lock as the shell sees it (07 §14, 01 §14.4): the engaged lock from
 * `engine.status.show_lock`, and whether it binds this session. A session
 * without the `show_lock` permission is *locked out* while the lock is on: it
 * runs in Show mode, edit modes and editing affordances are hidden, and the
 * engine refuses its document edits with `ShowLocked`.
 */

import { useStore } from 'zustand';
import { useShallow } from 'zustand/react/shallow';

import { type EngineStatus } from '@/net';
import { type StudioState } from '@/state';

import { hasPermission } from '../commands/registry';
import { useServices } from '../services';

export interface ShowLockState {
  readonly lock: ShowLockInfo | null;
  /** The session edits through an engaged lock (`show_lock` permission). */
  readonly exempt: boolean;
  /** The lock is on and binds this session. */
  readonly lockedOut: boolean;
  /** Who locked the show, for messages ("A", else "client 3"). */
  readonly by: string | null;
}

type ShowLockInfo = NonNullable<EngineStatus['show_lock']>;

const NO_PERMISSIONS: readonly string[] = [];

/** Pure: the show lock state of a store snapshot. */
export function showLockOf(s: StudioState): ShowLockState {
  const lock = s.status.engine?.show_lock ?? null;
  const exempt = hasPermission(s.conn.session?.permissions ?? NO_PERMISSIONS, 'show_lock');
  const by = lock === null ? null : lock.name !== '' ? lock.name : `client ${String(lock.by)}`;
  return { lock, exempt, lockedOut: lock !== null && !exempt, by };
}

export function useShowLockState(): ShowLockState {
  const { store } = useServices();
  return useStore(store, useShallow(showLockOf));
}
