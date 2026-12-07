/**
 * Output mode UI state (local): selected controller / port / run, the active
 * test target, walk position, find-address query, which panels are open and
 * the colour order wizard state. A vanilla Zustand store created by
 * `OutputMode`. Test levels default to 100% (no caps).
 *
 * Owner: patch agent.
 */

import { type StoreApi } from 'zustand/vanilla';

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
  readonly panel: 'strips' | 'universes' | 'guardrails' | 'installer';
}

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
}

export type OutputUi = OutputUiState & OutputUiActions;
export type OutputUiStore = StoreApi<OutputUi>;

export function createOutputStore(_initial?: Partial<OutputUiState>): OutputUiStore {
  throw new Error('owner: patch agent');
}
