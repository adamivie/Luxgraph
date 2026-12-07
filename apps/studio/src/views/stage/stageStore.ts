/**
 * Stage editor UI state (local, never sent to the engine; 07 §4.3 `ui`):
 * active tool, view kind, colour mode, multi-selection (07 §6.3 `Selection`
 * with `primary` + `items`), hover, personal bookmarks (prefs), overlay
 * toggles (labels `N`, wiring `Shift+W`, address labels `Alt+A`), gizmo space
 * and snapping, and the current gesture. A vanilla Zustand store per window,
 * created by `StageMode` and provided by context; selection changes are
 * mirrored into the shell selection (inspector) and published via presence.
 *
 * Owner: stage agent.
 */

import { type StoreApi } from 'zustand/vanilla';

import { type CameraState, type ColourMode, type ViewKind } from '@/viewport';

import { type StageTool } from './tools';

export type StageSelItem =
  | { readonly k: 'prop'; readonly id: string }
  | { readonly k: 'assembly'; readonly id: string }
  | { readonly k: 'group'; readonly id: string }
  | { readonly k: 'subprop'; readonly id: string }
  | { readonly k: 'canvas'; readonly id: string }
  | { readonly k: 'scenery'; readonly id: string }
  /** A single pixel (click-to-address, 09 C.4). */
  | { readonly k: 'pixel'; readonly index: number };

export interface StageSelection {
  readonly primary: StageSelItem | null;
  readonly items: readonly StageSelItem[];
}

export type GizmoSpace = 'world' | 'local';

export interface StageUiState {
  readonly tool: StageTool;
  readonly view: ViewKind | 'canvas';
  readonly canvas: string | null;
  readonly split: boolean;
  readonly colour: ColourMode;
  readonly exposure: number;
  readonly bulbScale: number;
  readonly showUnlit: boolean;
  readonly showLabels: boolean;
  readonly showWiring: boolean;
  readonly showAddresses: boolean;
  readonly selection: StageSelection;
  readonly hover: StageSelItem | null;
  readonly gizmoSpace: GizmoSpace;
  readonly snap: boolean;
  readonly gridM: number;
  readonly angleSnapDeg: number;
  /** Personal camera bookmarks 1…9 (07 §10.4; persisted in prefs per project). */
  readonly bookmarks: Readonly<Partial<Record<1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9, CameraState>>>;
  /** Wire node highlighted by the walk scrubber (07 §9.5, 09 C.4). */
  readonly walk: { readonly prop: string; readonly node: number } | null;
}

export interface StageUiActions {
  readonly setTool: (tool: StageTool) => void;
  readonly setView: (view: StageUiState['view'], canvas?: string | null) => void;
  readonly select: (
    items: readonly StageSelItem[],
    primary: StageSelItem | null,
    mode: 'replace' | 'add' | 'toggle',
  ) => void;
  readonly clearSelection: () => void;
  readonly setHover: (item: StageSelItem | null) => void;
  readonly toggle: (flag: 'showUnlit' | 'showLabels' | 'showWiring' | 'showAddresses' | 'snap' | 'split') => void;
  readonly setColour: (mode: ColourMode) => void;
  readonly setExposure: (ev: number) => void;
  readonly setBulbScale: (scale: number) => void;
  readonly setGizmoSpace: (space: GizmoSpace) => void;
  readonly saveBookmark: (slot: 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9, camera: CameraState) => void;
  readonly setWalk: (walk: StageUiState['walk']) => void;
}

export type StageUi = StageUiState & StageUiActions;
export type StageUiStore = StoreApi<StageUi>;

export function createStageStore(_initial?: Partial<StageUiState>): StageUiStore {
  throw new Error('owner: stage agent');
}
