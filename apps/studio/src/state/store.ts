import { useStore } from 'zustand';
import { createStore, type StoreApi } from 'zustand/vanilla';

import { createEngineSlices, type EngineSlices } from './engineSlices';
import { createUiSlice, type UiSlice } from './ui';

/**
 * The Studio store (07 §4.3): one Zustand store, composed of slices, each in
 * its own file. Engine-mirrored slices (`conn`, `doc`, `diag`, `history`,
 * `status`) are written only by the sync layer; `ui` is local-only. High-rate
 * live values are not here but in the LiveBus (07 §4.6). Still to come with
 * their features: `slots` metadata cache, `devices`, `presence`, `approvals`,
 * `prefs`.
 */
export type StudioState = UiSlice & EngineSlices;

export type StudioStore = StoreApi<StudioState>;

/** A fresh store (tests create their own; the app uses `studioStore`). */
export function createStudioStore(): StudioStore {
  return createStore<StudioState>()((...a) => ({
    ...createUiSlice(...a),
    ...createEngineSlices(...a),
  }));
}

/** The app-wide store instance. */
export const studioStore: StudioStore = createStudioStore();

/** React binding: subscribe to a selected part of the app store. */
export function useStudio<T>(selector: (state: StudioState) => T, store: StudioStore = studioStore): T {
  return useStore(store, selector);
}
