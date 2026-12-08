/**
 * Node editor UI state (local, never sent to the engine; 07 §4.3 `ui`): the
 * graph target and breadcrumb, viewport, multi-selection, hover, the current
 * pointer interaction, the palette, pinned thumbnails and the focused
 * instance. The document stays in the `@/state` mirror (view = mirror ⊕
 * pending); edits go through `EngineSync.submit` with predictions or ghosts
 * (`commands/graphEdits.ts`), so this store never holds a copy of the graph.
 *
 * Transient gesture state (a node drag offset, the wire being dragged, the
 * marquee) lives here and is rendered by transform/overlay without touching
 * the mirror; the drop sends one envelope and the prediction keeps the result
 * on screen until the patch confirms it (zero snap-back).
 *
 * A vanilla Zustand store per window, created by `GraphMode` and provided by
 * context (`graphContext.ts`).
 *
 * Owner: canvas agent (panel fields — palette, pinned, focusedInstance,
 * inspectorTab — are written by the panels agent through the actions below).
 */

import { type StoreApi } from 'zustand/vanilla';

import { type EntityId, type GraphTarget, type PortKeyDoc, type DropClass } from '@/model';

/** World ↔ screen transform: `screen = (world − origin) · zoom` (origin = top-left world point). */
export interface Viewport {
  readonly x: number;
  readonly y: number;
  readonly zoom: number;
}

export const MIN_ZOOM = 0.08;
export const MAX_ZOOM = 2.5;

/** Level of detail by zoom (07 §8.1 "LOD cards"; §6 of the B2 doc). */
export type Lod = 'full' | 'compact' | 'blocks';

export interface GraphSelection {
  readonly nodes: ReadonlySet<EntityId>;
  readonly edges: ReadonlySet<EntityId>;
  /** Drives the inspector (the shell selection mirrors it as `{k:'node', id, graph}`). */
  readonly primary: EntityId | null;
}

export const EMPTY_SELECTION: GraphSelection = { nodes: new Set(), edges: new Set(), primary: null };

/** One end of a wire drag. */
export interface PortEnd {
  readonly node: EntityId;
  readonly port: PortKeyDoc;
}

/** The pointer gesture in progress (one at a time). */
export type Interaction =
  | { readonly kind: 'idle' }
  | { readonly kind: 'pan'; readonly startX: number; readonly startY: number; readonly origin: Viewport }
  | {
      readonly kind: 'marquee';
      readonly x0: number;
      readonly y0: number;
      readonly x1: number;
      readonly y1: number;
      readonly mode: 'replace' | 'add' | 'toggle';
    }
  | {
      readonly kind: 'drag-nodes';
      readonly nodes: readonly EntityId[];
      /** World-space offset applied to `nodes` until drop. */
      readonly dx: number;
      readonly dy: number;
      /** Alt-drag duplicates on drop. */
      readonly duplicate: boolean;
    }
  | {
      readonly kind: 'drag-wire';
      readonly from: PortEnd;
      /** Pointer in world space. */
      readonly x: number;
      readonly y: number;
      /** Port under the pointer and its drop class (drives the converter glyph preview). */
      readonly over: { readonly end: PortEnd; readonly drop: DropClass } | null;
      /** Re-dragging an existing input edge out of its input (`Disconnect` on empty drop). */
      readonly detaching: EntityId | null;
    }
  | { readonly kind: 'cut-wires'; readonly points: readonly (readonly [number, number])[] };

/** The palette overlay (07 §8.2). */
export interface PaletteState {
  readonly open: boolean;
  /** World position the node is created at. */
  readonly at: readonly [number, number];
  /** Opened from a wire dropped on empty canvas: the created node gets wired. */
  readonly fromPort: PortEnd | null;
  readonly query: string;
  /** Highlighted hit (ghost preview follows it). */
  readonly active: number;
}

/**
 * Which instance thumbnails and live values come from (07 §8.6 "which
 * instance?"): the owner the user navigated from, else the engine's choice
 * (first playing instance, else a preview instance).
 */
export type FocusedInstance =
  | { readonly kind: 'auto' }
  | { readonly kind: 'clip'; readonly track: EntityId; readonly clip: EntityId }
  | { readonly kind: 'insert'; readonly insert: EntityId };

export interface GraphEditorState {
  /** Breadcrumb: the target being edited (`chain` = inline subgraph hosts). */
  readonly target: GraphTarget | null;
  /** Linked library graph opened from an instance (read-only banner, 07 §8.5). */
  readonly readOnlyReason: string | null;
  readonly viewport: Viewport;
  readonly viewportSize: { readonly w: number; readonly h: number };
  /** True while the viewport is moving or has moved < 500 ms ago (tap scheduler settle, 07 §8.6). */
  readonly viewportSettledAt: number;
  readonly selection: GraphSelection;
  readonly hoverNode: EntityId | null;
  readonly hoverNodeSince: number;
  readonly hoverEdge: EntityId | null;
  readonly interaction: Interaction;
  readonly snap: boolean;
  readonly gridPx: number;
  readonly showMinimap: boolean;
  readonly palette: PaletteState;
  readonly pinned: ReadonlySet<EntityId>;
  readonly focusedInstance: FocusedInstance;
  /** Nodes edited in the last few seconds (tap priority "recently edited", 07 §8.6). */
  readonly recentlyEdited: ReadonlyMap<EntityId, number>;
}

export interface GraphEditorActions {
  readonly open: (
    target: GraphTarget,
    opts?: { readonly readOnlyReason?: string | null; readonly instance?: FocusedInstance },
  ) => void;
  /** Enter an inline subgraph host (breadcrumb push). */
  readonly enter: (host: EntityId) => void;
  /** Breadcrumb pop to `depth` (0 = root graph). */
  readonly exitTo: (depth: number) => void;
  readonly setViewport: (v: Viewport, at: number) => void;
  readonly setViewportSize: (w: number, h: number) => void;
  readonly select: (
    sel: { readonly nodes?: readonly EntityId[]; readonly edges?: readonly EntityId[] },
    mode: 'replace' | 'add' | 'toggle',
    primary?: EntityId | null,
  ) => void;
  readonly clearSelection: () => void;
  readonly setHover: (node: EntityId | null, edge: EntityId | null, at: number) => void;
  readonly setInteraction: (i: Interaction) => void;
  readonly toggle: (flag: 'snap' | 'showMinimap') => void;
  readonly openPalette: (at: readonly [number, number], fromPort: PortEnd | null) => void;
  readonly setPaletteQuery: (query: string) => void;
  readonly setPaletteActive: (index: number) => void;
  readonly closePalette: () => void;
  readonly togglePinned: (node: EntityId) => void;
  readonly setFocusedInstance: (i: FocusedInstance) => void;
  readonly noteEdited: (nodes: readonly EntityId[], at: number) => void;
}

export type GraphEditor = GraphEditorState & GraphEditorActions;
export type GraphEditorStore = StoreApi<GraphEditor>;

/** Creates the store (one per window). */
export function createGraphEditorStore(_initial?: Partial<GraphEditorState>): GraphEditorStore {
  throw new Error('owner: canvas agent');
}

/** Level of detail for a zoom (hysteresis ±5 % around the thresholds so LOD does not flap while zooming). */
export function lodFor(_zoom: number, _previous: Lod): Lod {
  throw new Error('owner: canvas agent');
}
