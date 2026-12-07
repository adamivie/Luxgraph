/**
 * Document selectors for shell views. Each selects a subtree of the document
 * view (mirror ⊕ pending); immer's structural sharing keeps unchanged
 * subtrees identical, so derived lists are recomputed only when their
 * section changed (07 §4.3).
 */

import { useMemo } from 'react';
import { useStore } from 'zustand';

import { tokens } from '@/design';

import { useServices } from '../services';
import {
  type ControllerView,
  controllersOf,
  type DocSummary,
  graphsOf,
  masterIntensityOf,
  mixerOf,
  stageOf,
  summarize,
  type TrackView,
  tracksOf,
} from './docModel';

/** Tracks without a document colour render with this neutral chip. */
export const NEUTRAL_TRACK_COLOR = tokens.color.content[22];

function useView<T>(select: (doc: unknown) => T): T {
  const { store } = useServices();
  return useStore(store, (s) => select(s.doc.view));
}

export function useTracks(): readonly TrackView[] {
  const mixer = useView(mixerOf);
  return useMemo(() => tracksOf(mixer, NEUTRAL_TRACK_COLOR), [mixer]);
}

export function useMasterIntensity(): number {
  const mixer = useView(mixerOf);
  return useMemo(() => masterIntensityOf(mixer), [mixer]);
}

export function useControllers(): readonly ControllerView[] {
  const stage = useView(stageOf);
  return useMemo(() => controllersOf(stage), [stage]);
}

export function useDocSummary(): DocSummary {
  const view = useView((d) => d);
  return useMemo(() => summarize(view), [view]);
}

export function useGraphs(): ReturnType<typeof graphsOf> {
  const graphs = useView((d) =>
    typeof d === 'object' && d !== null ? (d as Record<string, unknown>)['graphs'] : undefined,
  );
  return useMemo(() => graphsOf({ graphs }), [graphs]);
}

/** True once a document snapshot has arrived. */
export function useHasDocument(): boolean {
  const { store } = useServices();
  return useStore(store, (s) => s.doc.rev !== null);
}
