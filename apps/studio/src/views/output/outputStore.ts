/**
 * Output mode UI state (local): selected controller / port / run, the active
 * test target, walk position, find-address query, which panels are open and
 * the colour order wizard state. A vanilla Zustand store created by
 * `OutputMode` (one per window, `outputStoreFor`). Test levels default to
 * 100% (no caps).
 *
 * Owner: patch agent.
 */

import { createStore, type StoreApi } from 'zustand/vanilla';

import { type ColorOrderWizardState, type RunRef } from '@/model';

export type TestTarget =
  | { readonly k: 'all' }
  | { readonly k: 'controller'; readonly id: string }
  | { readonly k: 'port'; readonly controller: string; readonly port: number }
  | { readonly k: 'prop'; readonly id: string };

export interface OutputUiState {
  readonly controller: string | null;
  readonly port: number | null;
  readonly run: RunRef | null;
  readonly testTarget: TestTarget;
  /** 0…1, default 1 (100%). */
  readonly testLevel: number;
  readonly walk: { readonly prop: string; readonly node: number } | null;
  readonly find: string;
  readonly wizard: ColorOrderWizardState | null;
  readonly panel: 'strips' | 'universes' | 'guardrails' | 'installer' | 'power';
  /** The last click-to-address / find-address answer shown in the readout bar. */
  readonly readout: { readonly text: string; readonly tone: 'info' | 'warn' } | null;
  /** The Add controller sheet: blank, or pre-filled from a controller ("Add like this…"). */
  readonly addSheet: AddSheetState | null;
}

export type AddSheetState = { readonly k: 'new' } | { readonly k: 'adopt'; readonly from: string };

export interface OutputUiActions {
  readonly selectController: (id: string | null) => void;
  readonly selectPort: (controller: string, port: number | null) => void;
  readonly selectRun: (run: RunRef | null) => void;
  readonly setTestTarget: (target: TestTarget) => void;
  readonly setTestLevel: (level: number) => void;
  readonly setWalk: (walk: OutputUiState['walk']) => void;
  readonly setFind: (query: string) => void;
  readonly setWizard: (state: ColorOrderWizardState | null) => void;
  readonly setPanel: (panel: OutputUiState['panel']) => void;
  readonly setReadout: (readout: OutputUiState['readout']) => void;
  readonly setAddSheet: (sheet: AddSheetState | null) => void;
}

export type OutputUi = OutputUiState & OutputUiActions;
export type OutputUiStore = StoreApi<OutputUi>;

export const OUTPUT_DEFAULTS: OutputUiState = {
  controller: null,
  port: null,
  run: null,
  testTarget: { k: 'all' },
  testLevel: 1,
  walk: null,
  find: '',
  wizard: null,
  panel: 'strips',
  readout: null,
  addSheet: null,
};

/** Clamps a test level to 0…1 (1 = full output; there is no lower cap). */
function level(v: number): number {
  return Number.isFinite(v) ? Math.min(1, Math.max(0, v)) : 1;
}

export function createOutputStore(initial?: Partial<OutputUiState>): OutputUiStore {
  return createStore<OutputUi>()((set) => ({
    ...OUTPUT_DEFAULTS,
    ...initial,
    selectController: (controller) => {
      set((s) => (s.controller === controller ? s : { controller, port: null, run: null }));
    },
    selectPort: (controller, port) => {
      set({ controller, port, run: null });
    },
    selectRun: (run) => {
      set(run === null ? { run } : { run, controller: run.controller, port: run.port });
    },
    setTestTarget: (testTarget) => {
      set({ testTarget });
    },
    setTestLevel: (v) => {
      set({ testLevel: level(v) });
    },
    setWalk: (walk) => {
      set({ walk });
    },
    setFind: (find) => {
      set({ find });
    },
    setWizard: (wizard) => {
      set({ wizard });
    },
    setPanel: (panel) => {
      set({ panel });
    },
    setReadout: (readout) => {
      set({ readout });
    },
    setAddSheet: (addSheet) => {
      set({ addSheet });
    },
  }));
}
