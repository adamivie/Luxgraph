import { useCallback, useSyncExternalStore } from 'react';

import { type TransportModel } from '@/state';

import { useEngine } from '../services';

export interface TransportView {
  readonly known: boolean;
  readonly playing: boolean;
  readonly bpm: number;
}

const UNKNOWN: TransportView = { known: false, playing: false, bpm: 120 };
const views = new WeakMap<TransportModel, TransportView>();

/** A stable snapshot of a transport model's discrete state (same object until something changes). */
function viewOf(t: TransportModel): TransportView {
  const prev = views.get(t);
  if (prev?.known === t.known && prev.playing === t.playing && prev.bpm === t.bpm) return prev;
  const next = { known: t.known, playing: t.playing, bpm: t.bpm };
  views.set(t, next);
  return next;
}

/**
 * Discrete transport state (play state, BPM) as React state. Sampled from the
 * LiveBus transport model once per frame; React only re-renders on change.
 * The beat position itself is drawn by the frame loop ({@link useBeatReadout}).
 */
export function useTransportView(): TransportView {
  const { connection } = useEngine();
  const subscribe = useCallback(
    (cb: () => void) => (connection === null ? () => undefined : connection.scheduler.addDraw(cb)),
    [connection],
  );
  const read = useCallback(
    () => (connection === null ? UNKNOWN : viewOf(connection.sync.bus.transport)),
    [connection],
  );
  return useSyncExternalStore(subscribe, read, read);
}

/** `bar.beat` (1-based) for a beat position. */
export function formatBeat(beat: number, beatsPerBar: number): string {
  if (!Number.isFinite(beat)) return '—';
  const b = Math.max(0, beat);
  const per = Math.max(1, Math.round(beatsPerBar));
  const bar = Math.floor(b / per) + 1;
  const inBar = Math.floor(b % per) + 1;
  return `${String(bar)}.${String(inBar)}`;
}

/**
 * A ref callback that writes the interpolated beat position into its element
 * every frame, without React re-renders (07 §4.8).
 */
export function useBeatReadout(): (el: HTMLElement | null) => (() => void) | undefined {
  const { connection } = useEngine();
  return useCallback(
    (el: HTMLElement | null) => {
      if (el === null) return undefined;
      const target = el;
      if (connection === null) {
        target.textContent = '—';
        return undefined;
      }
      const t = connection.sync.bus.transport;
      let last = '';
      return connection.scheduler.addDraw((now) => {
        const text = t.known ? formatBeat(t.beatNow(connection.client.clock, now), t.timeSig.num) : '—';
        if (text !== last) {
          last = text;
          target.textContent = text;
        }
      });
    },
    [connection],
  );
}
