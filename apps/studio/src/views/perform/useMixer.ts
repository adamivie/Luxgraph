/**
 * The mixer read model of the current document view (mirror ⊕ pending). The
 * mixer section keeps its identity until it changes (immer structural
 * sharing), so the parsed view is cached per section and every strip that
 * reads it shares one parse.
 *
 * Owner: design agent.
 */

import { useStore } from 'zustand';

import { type BusDoc, type MixerView, readMixer, type TrackDoc } from '@/model';
import { useServices } from '@/shell';

const EMPTY_SECTION = {};
const cache = new WeakMap<object, MixerView>();

function sectionOf(view: unknown): object {
  if (typeof view !== 'object' || view === null) return EMPTY_SECTION;
  const m = (view as Readonly<Record<string, unknown>>)['mixer'];
  return typeof m === 'object' && m !== null ? m : EMPTY_SECTION;
}

/** Parsed (cached) mixer view of a mixer section. */
export function mixerViewOf(section: object): MixerView {
  let v = cache.get(section);
  if (v === undefined) {
    v = readMixer(section);
    cache.set(section, v);
  }
  return v;
}

export function useMixer(): MixerView {
  const { store } = useServices();
  const section = useStore(store, (s) => sectionOf(s.doc.view));
  return mixerViewOf(section);
}

export function useTrack(id: string): TrackDoc | null {
  return useMixer().tracks.find((t) => t.id === id) ?? null;
}

export function useBus(id: string): BusDoc | null {
  return useMixer().buses.find((b) => b.id === id) ?? null;
}
