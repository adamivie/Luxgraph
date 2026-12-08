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

import { createStore, type StoreApi } from 'zustand/vanilla';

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

function sameItem(a: StageSelItem, b: StageSelItem): boolean {
  if (a.k !== b.k) return false;
  if (a.k === 'pixel' && b.k === 'pixel') return a.index === b.index;
  return 'id' in a && 'id' in b && a.id === b.id;
}

export const DEFAULT_STAGE_UI: StageUiState = {
  tool: 'select',
  view: 'perspective',
  canvas: null,
  split: false,
  colour: 'output',
  exposure: 1,
  bulbScale: 1,
  showUnlit: true,
  showLabels: false,
  showWiring: false,
  showAddresses: false,
  selection: { primary: null, items: [] },
  hover: null,
  gizmoSpace: 'world',
  snap: true,
  gridM: 0.05,
  angleSnapDeg: 15,
  bookmarks: {},
  walk: null,
};

export function createStageStore(initial: Partial<StageUiState> = {}): StageUiStore {
  return createStore<StageUi>()((set) => ({
    ...DEFAULT_STAGE_UI,
    ...initial,
    setTool: (tool) => {
      set({ tool });
    },
    setView: (view, canvas) => {
      set((s) => ({ view, canvas: canvas === undefined ? s.canvas : canvas }));
    },
    select: (items, primary, mode) => {
      set((s) => {
        let next: StageSelItem[];
        if (mode === 'replace') next = [...items];
        else if (mode === 'add')
          next = [...s.selection.items, ...items.filter((i) => !s.selection.items.some((x) => sameItem(x, i)))];
        else {
          next = s.selection.items.filter((x) => !items.some((i) => sameItem(x, i)));
          for (const i of items) if (!s.selection.items.some((x) => sameItem(x, i))) next.push(i);
        }
        const keep = primary !== null && next.some((x) => sameItem(x, primary));
        const p = keep ? primary : (next[next.length - 1] ?? null);
        return { selection: { primary: p, items: next } };
      });
    },
    clearSelection: () => {
      set({ selection: { primary: null, items: [] } });
    },
    setHover: (hover) => {
      set((s) =>
        s.hover === hover || (s.hover !== null && hover !== null && sameItem(s.hover, hover)) ? s : { hover },
      );
    },
    toggle: (flag) => {
      set((s) => ({ [flag]: !s[flag] }));
    },
    setColour: (colour) => {
      set({ colour });
    },
    setExposure: (exposure) => {
      set({ exposure: Math.min(8, Math.max(0, exposure)) });
    },
    setBulbScale: (bulbScale) => {
      set({ bulbScale: Math.min(8, Math.max(0.1, bulbScale)) });
    },
    setGizmoSpace: (gizmoSpace) => {
      set({ gizmoSpace });
    },
    saveBookmark: (slot, camera) => {
      set((s) => ({ bookmarks: { ...s.bookmarks, [slot]: camera } }));
    },
    setWalk: (walk) => {
      set({ walk });
    },
  }));
}

/** Prop ids of a selection (props only, in selection order). */
export function selectedProps(sel: StageSelection): readonly string[] {
  return sel.items.flatMap((i) => (i.k === 'prop' ? [i.id] : []));
}

export { sameItem };
