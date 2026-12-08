/**
 * Show lock notices (07 §14.4, M1c-A2 W6): what the lock banner says beyond
 * "Show locked by A". One small store per toast queue (every reporter of a
 * failed request has the queue, so `reportFailure` can feed it without
 * plumbing):
 *
 * - `refused`: the last edit attempt the engine refused with `ShowLocked`
 *   ("Undo refused: show locked by A"), shown inline in the lock banner;
 * - `blocked`: a mode switch the shell declined while locked out (`Ctrl+1…5`,
 *   a tab, a deep link), shown inline the same way;
 * - `previous`: the mode the session was in when the lock moved it to Show;
 * - `unlocked`: who released the lock, so Show offers the way back
 *   ("Show unlocked by A", "Back to Perform"). Never an automatic jump.
 */

import { useStore } from 'zustand';
import { createStore, type StoreApi } from 'zustand/vanilla';

import { type ToastQueue } from '@/design';
import { type WorkspaceMode } from '@/state';

import { useServices } from '../services';

export interface ShowLockNotices {
  readonly refused: string | null;
  readonly blocked: WorkspaceMode | null;
  readonly previous: WorkspaceMode | null;
  readonly unlocked: { readonly by: string; readonly back: WorkspaceMode } | null;
  readonly refuse: (action: string) => void;
  readonly block: (mode: WorkspaceMode) => void;
  readonly lockedFrom: (mode: WorkspaceMode | null) => void;
  readonly onUnlock: (by: string) => void;
  readonly clear: () => void;
  readonly dismissUnlocked: () => void;
}

const stores = new WeakMap<ToastQueue, StoreApi<ShowLockNotices>>();

/** The notices store of a shell (keyed by its toast queue). */
export function showLockNotices(toasts: ToastQueue): StoreApi<ShowLockNotices> {
  let s = stores.get(toasts);
  if (s === undefined) {
    s = createStore<ShowLockNotices>()((set, get) => ({
      refused: null,
      blocked: null,
      previous: null,
      unlocked: null,
      refuse: (action) => {
        set({ refused: action });
      },
      block: (mode) => {
        set({ blocked: mode });
      },
      lockedFrom: (mode) => {
        set({ previous: mode, unlocked: null, refused: null, blocked: null });
      },
      onUnlock: (by) => {
        const back = get().previous;
        set({ refused: null, blocked: null, previous: null, unlocked: back === null ? null : { by, back } });
      },
      clear: () => {
        set({ refused: null, blocked: null });
      },
      dismissUnlocked: () => {
        set({ unlocked: null });
      },
    }));
    stores.set(toasts, s);
  }
  return s;
}

/** The show lock notices of this shell (re-renders on change). */
export function useShowLockNotices(): ShowLockNotices {
  const { toasts } = useServices();
  return useStore(showLockNotices(toasts));
}
