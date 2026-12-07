/**
 * Show lock hook (07 §14, 01 §14.4): reads `ShowLockInfo` from
 * `sys.status`/`engine.status`, sets it with `sys.config.set {show_lock}`
 * (admin only); while locked, operators get the lock banner and edits are
 * refused by the engine (exit test 7).
 *
 * Owner: design agent.
 */

import { type ShowLockInfo } from '@/model';

export interface ShowLockApi {
  readonly lock: ShowLockInfo | null;
  readonly canToggle: boolean;
  readonly setLocked: (locked: boolean) => Promise<void>;
}

export function useShowLock(): ShowLockApi {
  throw new Error('owner: design agent');
}
