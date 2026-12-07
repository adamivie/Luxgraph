/**
 * Binding of a continuous control (fader, knob) to a live parameter (07 §4.6,
 * §4.7): pointer and keyboard gestures stream `live.set` through the gesture
 * controller and commit once on release; the display value is the LiveBus
 * value (local gesture override first, then the engine's resolved value),
 * falling back to the document value until the engine has published one.
 */

import { useCallback, useId, useMemo, useSyncExternalStore } from 'react';

import { type ParamPath } from '@/net';

import { useSync } from '../services';

export interface LiveParamBinding {
  readonly value: number;
  readonly onGestureStart: () => void;
  readonly onChange: (value: number) => void;
  readonly onGestureEnd: (committed: boolean) => void;
}

const NO_SUBSCRIPTION = (): (() => void) => () => undefined;

export function useLiveParam(param: ParamPath, docValue: number): LiveParamBinding {
  const sync = useSync();
  const key = `param:${param}:${useId()}`;
  const subscribe = useCallback(
    (cb: () => void) => (sync === null ? NO_SUBSCRIPTION() : sync.bus.subscribePath(param, cb)),
    [sync, param],
  );
  const read = useCallback(() => (sync === null ? Number.NaN : sync.bus.readPath(param)), [sync, param]);
  const live = useSyncExternalStore(subscribe, read, read);
  const value = Number.isFinite(live) ? live : docValue;

  return useMemo<LiveParamBinding>(
    () => ({
      value,
      onGestureStart: () => {
        sync?.gestures.begin(key, [param], [value]);
      },
      onChange: (v) => {
        if (sync === null) return;
        if (sync.gestures.state(key).kind === 'idle') sync.gestures.begin(key, [param], [value]);
        sync.gestures.update(key, [v]);
      },
      onGestureEnd: (committed) => {
        sync?.gestures.end(key, committed);
      },
    }),
    [sync, key, param, value],
  );
}
