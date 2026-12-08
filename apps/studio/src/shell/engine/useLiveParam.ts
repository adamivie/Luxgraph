/**
 * Binding of a continuous control (fader, knob) to a live parameter (07 §4.6,
 * §4.7): pointer and keyboard gestures stream `live.set` through the gesture
 * controller and commit once on release; the display value is the LiveBus
 * value (local gesture override first, then the engine's resolved value),
 * falling back to the document value until the engine has published one.
 *
 * It also reports the control's badges: `live` while the engine holds a live
 * override on the parameter (`live.state` mask, the `L` badge), and `holder`
 * while another client has just taken the gesture over (07 §4.7 preemption,
 * "Held by …" for 2 s). A drag that was taken over sends nothing more until
 * its pointer is released.
 */

import { useCallback, useId, useMemo, useSyncExternalStore } from 'react';

import { type ClientId, type ParamPath } from '@/net';
import { type GestureState } from '@/state';

import { useSync } from '../services';

export interface GestureHolder {
  readonly by: ClientId;
  readonly name: string;
}

export interface LiveParamBinding {
  readonly param: ParamPath;
  readonly value: number;
  /** The engine holds a live override on this parameter (07 §7.3 `L` badge). */
  readonly live: boolean;
  /** Another client took this control over (shown for 2 s), or null. */
  readonly holder: GestureHolder | null;
  readonly onGestureStart: () => void;
  readonly onChange: (value: number) => void;
  readonly onGestureEnd: (committed: boolean) => void;
}

const NO_SUBSCRIPTION = (): (() => void) => () => undefined;
const IDLE: GestureState = { kind: 'idle' };

export function useLiveParam(param: ParamPath, docValue: number): LiveParamBinding {
  const sync = useSync();
  const key = `param:${param}:${useId()}`;
  const subscribe = useCallback(
    (cb: () => void) => (sync === null ? NO_SUBSCRIPTION() : sync.bus.subscribePath(param, cb)),
    [sync, param],
  );
  const read = useCallback(() => (sync === null ? Number.NaN : sync.bus.readPath(param)), [sync, param]);
  const readLive = useCallback(() => sync !== null && sync.bus.isLivePath(param), [sync, param]);
  const resolved = useSyncExternalStore(subscribe, read, read);
  const live = useSyncExternalStore(subscribe, readLive, readLive);
  const subscribeGesture = useCallback(
    (cb: () => void) =>
      sync === null
        ? NO_SUBSCRIPTION()
        : sync.gestures.onChange((k) => {
            if (k === key) cb();
          }),
    [sync, key],
  );
  const readGesture = useCallback((): GestureState => {
    const s = sync === null ? IDLE : sync.gestures.state(key);
    // A stable snapshot: `state()` returns a fresh idle object.
    return s.kind === 'idle' ? IDLE : s;
  }, [sync, key]);
  const gesture = useSyncExternalStore(subscribeGesture, readGesture, readGesture);
  const value = Number.isFinite(resolved) ? resolved : docValue;
  const holderBy = gesture.kind === 'preempted' ? gesture.by : null;
  const holderName = gesture.kind === 'preempted' ? gesture.byName : null;

  return useMemo<LiveParamBinding>(
    () => ({
      param,
      value,
      live,
      holder: holderBy === null || holderName === null ? null : { by: holderBy, name: holderName },
      onGestureStart: () => {
        sync?.gestures.begin(key, [param], [value]);
      },
      onChange: (v) => {
        if (sync === null || sync.gestures.wasTaken(key)) return;
        if (sync.gestures.state(key).kind === 'idle') sync.gestures.begin(key, [param], [value]);
        sync.gestures.update(key, [v]);
      },
      onGestureEnd: (committed) => {
        sync?.gestures.end(key, committed);
      },
    }),
    [sync, key, param, value, live, holderBy, holderName],
  );
}
