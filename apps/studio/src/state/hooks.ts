/**
 * React bindings for the sync layer (07 §4.3, §4.6).
 */

import { useCallback, useSyncExternalStore } from 'react';

import { type ConnState, type DocPath, type ParamPath } from '@/net';

import { getPath } from './doc';
import { type LiveBus } from './liveBus';
import { studioStore, type StudioStore, useStudio } from './store';

/** Connection state (07 §4.2) for banners and status chips. */
export function useConnState(store: StudioStore = studioStore): ConnState {
  return useStudio((s) => s.conn.state, store);
}

/**
 * A value of the document *view* (mirror ⊕ pending) at a JSON pointer.
 * Re-renders only when that subtree's identity changes (structural sharing).
 */
export function useDocValue(path: DocPath, store: StudioStore = studioStore): unknown {
  return useStudio((s) => getPath(s.doc.view, path), store);
}

/**
 * Display value of a live parameter (local gesture override first, else the
 * engine's resolved value; NaN when unknown — show "—"). Updates at most once
 * per animation frame. Continuously animated widgets (meters, rings) should
 * register a draw callback with the frame scheduler instead.
 */
export function useSlotValue(bus: LiveBus, path: ParamPath): number {
  const subscribe = useCallback((cb: () => void) => bus.subscribePath(path, cb), [bus, path]);
  const read = useCallback(() => bus.readPath(path), [bus, path]);
  return useSyncExternalStore(subscribe, read, read);
}
