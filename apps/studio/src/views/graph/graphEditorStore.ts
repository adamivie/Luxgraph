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

import { createStore, type StoreApi } from 'zustand/vanilla';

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
      /** The pressed node: its snapped position drives the offset. */
      readonly anchor: EntityId;
      /** Pointer-down position (screen px) and whether the drag threshold was crossed. */
      readonly startX: number;
      readonly startY: number;
      readonly moved: boolean;
      /** Modifier state at press (a click without drag narrows a multi-selection to the node). */
      readonly plainClick: boolean;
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
  /**
   * Where a card of a given size lands (keyboard-opened palette): the nearest
   * free spot to the requested point for that card's real footprint, so a tall
   * node never covers an existing one. Null: exactly at `at`.
   */
  readonly place: PlaceFn | null;
}

/** Top-left world position for a new card of `size` (see {@link PaletteState.place}). */
export type PlaceFn = (size: { readonly w: number; readonly h: number }) => readonly [number, number];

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
  /** Level of detail of the viewport zoom (with hysteresis, {@link lodFor}). */
  readonly lod: Lod;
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
  /**
   * The engine replaced the document (a project open, new or recover, `docGeneration`):
   * forget everything that named its entities — selection, hover, interaction, palette, pins,
   * recent edits and the focused instance. The target and the view stay; a target that no
   * longer exists is handled by the mode as before (C1 verification §6.9).
   */
  readonly resetForDocument: () => void;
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
  readonly openPalette: (at: readonly [number, number], fromPort: PortEnd | null, place?: PlaceFn | null) => void;
  readonly setPaletteQuery: (query: string) => void;
  readonly setPaletteActive: (index: number) => void;
  readonly closePalette: () => void;
  readonly togglePinned: (node: EntityId) => void;
  readonly setFocusedInstance: (i: FocusedInstance) => void;
  readonly noteEdited: (nodes: readonly EntityId[], at: number) => void;
}

export type GraphEditor = GraphEditorState & GraphEditorActions;
export type GraphEditorStore = StoreApi<GraphEditor>;

/** Default editor state (no target, origin at the world origin, zoom 1). */
export function initialGraphEditorState(): GraphEditorState {
  return {
    target: null,
    readOnlyReason: null,
    viewport: { x: 0, y: 0, zoom: 1 },
    lod: 'full',
    viewportSize: { w: 0, h: 0 },
    viewportSettledAt: 0,
    selection: EMPTY_SELECTION,
    hoverNode: null,
    hoverNodeSince: 0,
    hoverEdge: null,
    interaction: { kind: 'idle' },
    snap: true,
    gridPx: 16,
    showMinimap: true,
    palette: CLOSED_PALETTE,
    pinned: new Set(),
    focusedInstance: { kind: 'auto' },
    recentlyEdited: new Map(),
  };
}

const CLOSED_PALETTE: PaletteState = { open: false, at: [0, 0], fromPort: null, query: '', active: 0, place: null };

/** How long a node counts as "recently edited" for tap priority (07 §8.6). */
const RECENT_EDIT_MS = 5000;

function sameTarget(a: GraphTarget | null, b: GraphTarget | null): boolean {
  if (a === null || b === null) return a === b;
  return a.root === b.root && a.chain.length === b.chain.length && a.chain.every((h, i) => b.chain[i] === h);
}

function clampZoom(z: number): number {
  return Number.isFinite(z) ? Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z)) : 1;
}

function applySet(
  base: ReadonlySet<EntityId>,
  ids: readonly EntityId[],
  mode: 'replace' | 'add' | 'toggle',
): ReadonlySet<EntityId> {
  if (mode === 'replace') return new Set(ids);
  const next = new Set(base);
  for (const id of ids) {
    if (mode === 'add') next.add(id);
    else if (next.has(id)) next.delete(id);
    else next.add(id);
  }
  return next;
}

/** Creates the store (one per window). */
export function createGraphEditorStore(initial?: Partial<GraphEditorState>): GraphEditorStore {
  return createStore<GraphEditor>()((set, get) => {
    /** Leaving a graph level resets everything that belongs to it. */
    const levelReset = {
      selection: EMPTY_SELECTION,
      hoverNode: null,
      hoverEdge: null,
      interaction: { kind: 'idle' },
      palette: CLOSED_PALETTE,
    } as const satisfies Partial<GraphEditorState>;
    return {
      ...initialGraphEditorState(),
      ...initial,
      open: (target, opts) => {
        const s = get();
        const keep = sameTarget(s.target, target);
        set({
          ...(keep ? {} : levelReset),
          target,
          readOnlyReason: opts?.readOnlyReason ?? null,
          ...(opts?.instance === undefined ? {} : { focusedInstance: opts.instance }),
        });
      },
      enter: (host) => {
        const t = get().target;
        if (t === null) return;
        set({ ...levelReset, target: { root: t.root, chain: [...t.chain, host] } });
      },
      exitTo: (depth) => {
        const t = get().target;
        if (t === null) return;
        const d = Math.max(0, Math.min(t.chain.length, Math.floor(depth)));
        if (d === t.chain.length) return;
        set({ ...levelReset, target: { root: t.root, chain: t.chain.slice(0, d) } });
      },
      resetForDocument: () => {
        set({
          ...levelReset,
          hoverNodeSince: 0,
          pinned: new Set(),
          recentlyEdited: new Map(),
          focusedInstance: { kind: 'auto' },
        });
      },
      setViewport: (v, at) => {
        if (!Number.isFinite(v.x) || !Number.isFinite(v.y)) return;
        const zoom = clampZoom(v.zoom);
        set({ viewport: { x: v.x, y: v.y, zoom }, lod: lodFor(zoom, get().lod), viewportSettledAt: at });
      },
      setViewportSize: (w, h) => {
        const cur = get().viewportSize;
        if (cur.w === w && cur.h === h) return;
        set({ viewportSize: { w: Math.max(0, w), h: Math.max(0, h) } });
      },
      select: (sel, mode, primary) => {
        const s = get().selection;
        const nodes = applySet(s.nodes, sel.nodes ?? [], mode);
        const edges = applySet(s.edges, sel.edges ?? [], mode);
        let p: EntityId | null;
        if (primary !== undefined) p = primary;
        else {
          const last = sel.nodes?.[sel.nodes.length - 1];
          p =
            last !== undefined && nodes.has(last)
              ? last
              : s.primary !== null && nodes.has(s.primary)
                ? s.primary
                : null;
          if (p === null && nodes.size > 0) p = [...nodes][nodes.size - 1] ?? null;
        }
        if (p !== null && !nodes.has(p)) p = null;
        set({ selection: { nodes, edges, primary: p } });
      },
      clearSelection: () => {
        if (get().selection === EMPTY_SELECTION) return;
        set({ selection: EMPTY_SELECTION });
      },
      setHover: (node, edge, at) => {
        const s = get();
        if (s.hoverNode === node && s.hoverEdge === edge) return;
        set({ hoverNode: node, hoverEdge: edge, hoverNodeSince: s.hoverNode === node ? s.hoverNodeSince : at });
      },
      setInteraction: (i) => {
        set({ interaction: i });
      },
      toggle: (flag) => {
        if (flag === 'snap') set({ snap: !get().snap });
        else set({ showMinimap: !get().showMinimap });
      },
      openPalette: (at, fromPort, place = null) => {
        set({ palette: { open: true, at: [at[0], at[1]], fromPort, query: '', active: 0, place } });
      },
      setPaletteQuery: (query) => {
        set({ palette: { ...get().palette, query, active: 0 } });
      },
      setPaletteActive: (index) => {
        set({ palette: { ...get().palette, active: Math.max(0, Math.floor(index)) } });
      },
      closePalette: () => {
        if (!get().palette.open) return;
        set({ palette: CLOSED_PALETTE });
      },
      togglePinned: (node) => {
        set({ pinned: applySet(get().pinned, [node], 'toggle') });
      },
      setFocusedInstance: (i) => {
        set({ focusedInstance: i });
      },
      noteEdited: (nodes, at) => {
        const next = new Map<EntityId, number>();
        for (const [id, t] of get().recentlyEdited) if (at - t < RECENT_EDIT_MS) next.set(id, t);
        for (const id of nodes) next.set(id, at);
        set({ recentlyEdited: next });
      },
    };
  });
}

/** Zoom thresholds between LODs (07 §8.1): `full` ≥ 0.55 > `compact` ≥ 0.3 > `blocks`. */
export const LOD_THRESHOLDS = { compact: 0.3, full: 0.55 } as const;
const HYSTERESIS = 0.05;

/** Level of detail for a zoom (hysteresis ±5 % around the thresholds so LOD does not flap while zooming). */
export function lodFor(zoom: number, previous: Lod): Lod {
  const up = 1 + HYSTERESIS;
  const down = 1 - HYSTERESIS;
  const { compact, full } = LOD_THRESHOLDS;
  switch (previous) {
    case 'full':
      if (zoom >= full * down) return 'full';
      return zoom >= compact * down ? 'compact' : 'blocks';
    case 'compact':
      if (zoom >= full * up) return 'full';
      return zoom >= compact * down ? 'compact' : 'blocks';
    case 'blocks':
      if (zoom < compact * up) return 'blocks';
      return zoom >= full * up ? 'full' : 'compact';
  }
}
