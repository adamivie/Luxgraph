/**
 * The canvas pointer/keyboard state machine as a pure reducer:
 * `step(state, event, ctx) → { interaction, effects }`. The React layer only
 * forwards events and runs effects (send edits, open the palette, set
 * selection), so every gesture is unit-testable without a DOM.
 *
 * Gestures: pan (middle/space-drag/two-finger), wheel zoom at pointer, click
 * select / Shift add / Ctrl toggle, marquee (drag on empty canvas), multi-drag
 * with snapping (Alt = duplicate on drop), wire drag from any port (drop on a
 * port → connect with the drop class; on empty canvas → palette with
 * `fromPort`; drag an input's wire out → detach), Ctrl+drag across wires →
 * cut, double-click → palette or enter subgraph.
 *
 * Owner: canvas agent.
 */

import { type DropClass, editLabel, type EntityId, type LocalEdit, type Vec2 } from '@/model';

import { type GraphSelection, type Interaction, type PortEnd, type Viewport } from '../graphEditorStore';
import { type Rect, rectFromCorners, screenToWorld } from './viewportMath';

export type CanvasEvent =
  | {
      readonly type: 'pointer-down';
      readonly button: number;
      readonly sx: number;
      readonly sy: number;
      readonly target: HitTarget;
      readonly shift: boolean;
      readonly mod: boolean;
      readonly alt: boolean;
      readonly space: boolean;
    }
  | { readonly type: 'pointer-move'; readonly sx: number; readonly sy: number; readonly over: HitTarget }
  | { readonly type: 'pointer-up'; readonly sx: number; readonly sy: number; readonly over: HitTarget }
  | { readonly type: 'cancel' }
  | { readonly type: 'double-click'; readonly sx: number; readonly sy: number; readonly target: HitTarget };

/** What is under the pointer (from the spatial index + port anchors, never DOM hit testing). */
export type HitTarget =
  | { readonly kind: 'empty' }
  | { readonly kind: 'node'; readonly node: EntityId }
  | { readonly kind: 'port'; readonly end: PortEnd; readonly direction: 'in' | 'out' }
  | { readonly kind: 'edge'; readonly edge: EntityId }
  | { readonly kind: 'glyph'; readonly edge: EntityId };

export interface StepContext {
  readonly viewport: Viewport;
  readonly selection: GraphSelection;
  readonly snap: boolean;
  readonly gridPx: number;
  /** Non-null when the graph cannot be edited (linked library, show lock): the reason shown on refusal. */
  readonly readOnly: string | null;
  /** Drop class of a wire `from` (an output) → `to` (an input or param), resolved types first. */
  readonly classify: (from: PortEnd, to: PortEnd) => DropClass;
  /** The edge into an input, if any (detach gesture). */
  readonly edgeInto: (end: PortEnd) => EntityId | null;
  /** The output end of an edge (detach re-drags from it). */
  readonly edgeSource: (edge: EntityId) => PortEnd | null;
  /** The input end of an edge. */
  readonly edgeTarget: (edge: EntityId) => PortEnd | null;
  readonly positionOf: (node: EntityId) => Vec2 | null;
  /** Node ids intersecting a world rectangle (marquee). */
  readonly nodesIn: (rect: Rect) => readonly EntityId[];
  /** Edges whose curves the world polyline crosses (cut). */
  readonly wiresCrossing: (points: readonly (readonly [number, number])[]) => readonly EntityId[];
  /** Top-left corners of nodes near a world point, excluding `exclude` (alignment snapping). */
  readonly neighbours: (
    x: number,
    y: number,
    exclude: ReadonlySet<EntityId>,
  ) => readonly { readonly x: number; readonly y: number }[];
  readonly isSubgraphHost: (node: EntityId) => boolean;
  readonly mint: () => EntityId;
}

export type Effect =
  | {
      readonly kind: 'select';
      readonly nodes: readonly EntityId[];
      readonly edges: readonly EntityId[];
      readonly mode: 'replace' | 'add' | 'toggle';
    }
  | { readonly kind: 'viewport'; readonly viewport: Viewport }
  | { readonly kind: 'edit'; readonly label: string; readonly edits: readonly LocalEdit[] }
  | {
      readonly kind: 'explicit-converter';
      readonly from: PortEnd;
      readonly to: PortEnd;
      readonly nodeType: string;
      readonly label: string;
      /** Converter ports (from the drop class). */
      readonly inPort: string;
      readonly outPort: string;
      /** The edge being re-dragged, removed in the same envelope. */
      readonly replacing: EntityId | null;
    }
  /** Alt-drag: duplicate `nodes` offset by `(dx, dy)` (internal edges kept). */
  | { readonly kind: 'duplicate'; readonly nodes: readonly EntityId[]; readonly dx: number; readonly dy: number }
  | { readonly kind: 'palette'; readonly at: readonly [number, number]; readonly fromPort: PortEnd | null }
  | { readonly kind: 'enter-subgraph'; readonly host: EntityId }
  | { readonly kind: 'edge-inspector'; readonly edge: EntityId }
  | { readonly kind: 'refused'; readonly message: string };

/** Screen distance a press must travel before it becomes a drag. */
export const DRAG_THRESHOLD_PX = 3;
/** Alignment snap distance (screen px). */
export const ALIGN_SNAP_PX = 6;

const IDLE: Interaction = { kind: 'idle' };

interface Result {
  readonly interaction: Interaction;
  readonly effects: readonly Effect[];
}

function result(interaction: Interaction, ...effects: Effect[]): Result {
  return { interaction, effects };
}

function samePortEnd(a: PortEnd, b: PortEnd): boolean {
  return a.node === b.node && a.port.dir === b.port.dir && a.port.key === b.port.key;
}

/** Orders a wire's two ends as (output, input) or null when they cannot form an edge. */
export function wireEnds(a: PortEnd, b: PortEnd): { readonly out: PortEnd; readonly in: PortEnd } | null {
  if (a.node === b.node) return null;
  if (a.port.dir === 'out' && b.port.dir !== 'out') return { out: a, in: b };
  if (b.port.dir === 'out' && a.port.dir !== 'out') return { out: b, in: a };
  return null;
}

function dropOver(
  from: PortEnd,
  over: HitTarget,
  ctx: StepContext,
): Extract<Interaction, { kind: 'drag-wire' }>['over'] {
  if (over.kind !== 'port') return null;
  const ends = wireEnds(from, over.end);
  if (ends === null) return null;
  return { end: over.end, drop: ctx.classify(ends.out, ends.in) };
}

function selectMode(shift: boolean, mod: boolean): 'replace' | 'add' | 'toggle' {
  return mod ? 'toggle' : shift ? 'add' : 'replace';
}

function pointerDown(ev: Extract<CanvasEvent, { type: 'pointer-down' }>, ctx: StepContext): Result {
  const v = ctx.viewport;
  const [wx, wy] = screenToWorld(v, ev.sx, ev.sy);
  if (ev.button === 1 || (ev.button === 0 && ev.space)) {
    return result({ kind: 'pan', startX: ev.sx, startY: ev.sy, origin: v });
  }
  if (ev.button !== 0) return result(IDLE);
  const t = ev.target;
  switch (t.kind) {
    case 'empty':
      if (ev.mod) {
        if (ctx.readOnly !== null) return result(IDLE, { kind: 'refused', message: ctx.readOnly });
        return result({ kind: 'cut-wires', points: [[wx, wy]] });
      }
      return result({ kind: 'marquee', x0: wx, y0: wy, x1: wx, y1: wy, mode: ev.shift ? 'add' : 'replace' });
    case 'node': {
      const mode = selectMode(ev.shift, ev.mod);
      const inSel = ctx.selection.nodes.has(t.node);
      const effects: Effect[] = [];
      let nodes: EntityId[];
      if (mode === 'replace') {
        if (!inSel) effects.push({ kind: 'select', nodes: [t.node], edges: [], mode: 'replace' });
        nodes = inSel ? [...ctx.selection.nodes] : [t.node];
      } else {
        effects.push({ kind: 'select', nodes: [t.node], edges: [], mode });
        const next = new Set(ctx.selection.nodes);
        if (mode === 'toggle' && inSel) next.delete(t.node);
        else next.add(t.node);
        nodes = [...next];
      }
      if (!nodes.includes(t.node)) return result(IDLE, ...effects);
      if (ctx.readOnly !== null) return result(IDLE, ...effects);
      return result(
        {
          kind: 'drag-nodes',
          nodes,
          anchor: t.node,
          startX: ev.sx,
          startY: ev.sy,
          moved: false,
          plainClick: mode === 'replace' && inSel,
          dx: 0,
          dy: 0,
          duplicate: ev.alt,
        },
        ...effects,
      );
    }
    case 'port': {
      if (ctx.readOnly !== null) return result(IDLE, { kind: 'refused', message: ctx.readOnly });
      if (t.end.port.dir !== 'out') {
        const existing = ctx.edgeInto(t.end);
        const src = existing === null ? null : ctx.edgeSource(existing);
        if (existing !== null && src !== null) {
          return result({ kind: 'drag-wire', from: src, x: wx, y: wy, over: null, detaching: existing });
        }
      }
      return result({ kind: 'drag-wire', from: t.end, x: wx, y: wy, over: null, detaching: null });
    }
    case 'edge':
      return result(IDLE, { kind: 'select', nodes: [], edges: [t.edge], mode: selectMode(ev.shift, ev.mod) });
    case 'glyph':
      return result(
        IDLE,
        { kind: 'select', nodes: [], edges: [t.edge], mode: 'replace' },
        { kind: 'edge-inspector', edge: t.edge },
      );
  }
}

function dragNodesMove(
  state: Extract<Interaction, { kind: 'drag-nodes' }>,
  sx: number,
  sy: number,
  ctx: StepContext,
): Extract<Interaction, { kind: 'drag-nodes' }> {
  const moved = state.moved || Math.hypot(sx - state.startX, sy - state.startY) >= DRAG_THRESHOLD_PX;
  if (!moved) return state;
  const z = ctx.viewport.zoom;
  const rawDx = (sx - state.startX) / z;
  const rawDy = (sy - state.startY) / z;
  const pos = ctx.positionOf(state.anchor);
  if (pos === null) return { ...state, moved, dx: rawDx, dy: rawDy };
  const tx = pos[0] + rawDx;
  const ty = pos[1] + rawDy;
  const [nx, ny] = snapPosition(tx, ty, {
    snap: ctx.snap,
    gridPx: ctx.gridPx,
    neighbours: ctx.neighbours(tx, ty, new Set(state.nodes)),
    tolerance: ALIGN_SNAP_PX / z,
  });
  return { ...state, moved, dx: nx - pos[0], dy: ny - pos[1] };
}

function dragNodesUp(state: Extract<Interaction, { kind: 'drag-nodes' }>, ctx: StepContext): Result {
  if (!state.moved) {
    // A plain click on an already-selected node narrows the selection to it.
    if (state.plainClick && ctx.selection.nodes.size > 1)
      return result(IDLE, { kind: 'select', nodes: [state.anchor], edges: [], mode: 'replace' });
    return result(IDLE);
  }
  if (state.dx === 0 && state.dy === 0) return result(IDLE);
  if (state.duplicate) return result(IDLE, { kind: 'duplicate', nodes: state.nodes, dx: state.dx, dy: state.dy });
  const moves: { node: EntityId; pos: Vec2 }[] = [];
  for (const node of state.nodes) {
    const p = ctx.positionOf(node);
    if (p !== null) moves.push({ node, pos: [p[0] + state.dx, p[1] + state.dy] });
  }
  if (moves.length === 0) return result(IDLE);
  const edits: LocalEdit[] = [{ kind: 'move_nodes', moves }];
  return result(IDLE, { kind: 'edit', label: editLabel(edits), edits });
}

function dragWireUp(state: Extract<Interaction, { kind: 'drag-wire' }>, over: HitTarget, ctx: StepContext): Result {
  const target = over.kind === 'port' ? over.end : null;
  const ends = target === null ? null : wireEnds(state.from, target);
  if (target === null || ends === null) {
    if (state.detaching !== null)
      return result(IDLE, {
        kind: 'edit',
        label: 'Disconnect',
        edits: [{ kind: 'disconnect', edge: state.detaching }],
      });
    if (over.kind === 'empty') return result(IDLE, { kind: 'palette', at: [state.x, state.y], fromPort: state.from });
    return result(IDLE);
  }
  if (state.detaching !== null) {
    const was = ctx.edgeTarget(state.detaching);
    if (was !== null && samePortEnd(was, ends.in)) return result(IDLE);
  }
  const drop = ctx.classify(ends.out, ends.in);
  const replaced: LocalEdit[] = state.detaching === null ? [] : [{ kind: 'disconnect', edge: state.detaching }];
  switch (drop.kind) {
    case 'exact':
    case 'promote':
    case 'auto': {
      const edits: LocalEdit[] = [
        ...replaced,
        { kind: 'connect', edge: { id: ctx.mint(), from: ends.out, to: ends.in } },
      ];
      return result(IDLE, { kind: 'edit', label: 'Connect', edits });
    }
    case 'explicit':
      return result(IDLE, {
        kind: 'explicit-converter',
        from: ends.out,
        to: ends.in,
        nodeType: drop.nodeType,
        label: drop.label,
        inPort: drop.inPort,
        outPort: drop.outPort,
        replacing: state.detaching,
      });
    case 'none':
      return result(IDLE, { kind: 'refused', message: `${drop.code}: ${drop.message}` });
  }
}

export function step(
  state: Interaction,
  event: CanvasEvent,
  ctx: StepContext,
): { readonly interaction: Interaction; readonly effects: readonly Effect[] } {
  if (event.type === 'cancel') return result(IDLE);
  if (event.type === 'pointer-down') return pointerDown(event, ctx);
  if (event.type === 'double-click') {
    const t = event.target;
    const [wx, wy] = screenToWorld(ctx.viewport, event.sx, event.sy);
    switch (t.kind) {
      case 'node':
        return ctx.isSubgraphHost(t.node) ? result(IDLE, { kind: 'enter-subgraph', host: t.node }) : result(state);
      case 'empty':
        if (ctx.readOnly !== null) return result(IDLE, { kind: 'refused', message: ctx.readOnly });
        return result(IDLE, { kind: 'palette', at: [wx, wy], fromPort: null });
      case 'glyph':
      case 'edge':
        return result(IDLE, { kind: 'edge-inspector', edge: t.edge });
      case 'port':
        return result(state);
    }
  }
  const [wx, wy] = screenToWorld(ctx.viewport, event.sx, event.sy);
  if (event.type === 'pointer-move') {
    switch (state.kind) {
      case 'idle':
        return result(state);
      case 'pan': {
        const z = state.origin.zoom;
        const viewport: Viewport = {
          x: state.origin.x - (event.sx - state.startX) / z,
          y: state.origin.y - (event.sy - state.startY) / z,
          zoom: z,
        };
        return result(state, { kind: 'viewport', viewport });
      }
      case 'marquee':
        return result({ ...state, x1: wx, y1: wy });
      case 'drag-nodes':
        return result(dragNodesMove(state, event.sx, event.sy, ctx));
      case 'drag-wire':
        return result({ ...state, x: wx, y: wy, over: dropOver(state.from, event.over, ctx) });
      case 'cut-wires':
        return result({ ...state, points: [...state.points, [wx, wy]] });
    }
  }
  // pointer-up
  switch (state.kind) {
    case 'idle':
    case 'pan':
      return result(IDLE);
    case 'marquee': {
      const rect = rectFromCorners(state.x0, state.y0, wx, wy);
      const tiny = Math.max(rect.w, rect.h) * ctx.viewport.zoom < DRAG_THRESHOLD_PX;
      if (tiny) return result(IDLE, ...(state.mode === 'replace' ? [clearSelection] : []));
      return result(IDLE, { kind: 'select', nodes: ctx.nodesIn(rect), edges: [], mode: state.mode });
    }
    case 'drag-nodes':
      return dragNodesUp(dragNodesMove(state, event.sx, event.sy, ctx), ctx);
    case 'drag-wire':
      return dragWireUp({ ...state, x: wx, y: wy }, event.over, ctx);
    case 'cut-wires': {
      const edges = ctx.wiresCrossing([...state.points, [wx, wy]]);
      if (edges.length === 0) return result(IDLE);
      const edits: LocalEdit[] = edges.map((edge) => ({ kind: 'disconnect', edge }));
      return result(IDLE, {
        kind: 'edit',
        label: edges.length === 1 ? 'Cut wire' : `Cut ${String(edges.length)} wires`,
        edits,
      });
    }
  }
}

const clearSelection: Effect = { kind: 'select', nodes: [], edges: [], mode: 'replace' };

/** Snaps a world position to the grid (when enabled) and to aligned neighbour edges (≤ 6 px). */
export function snapPosition(
  x: number,
  y: number,
  ctx: {
    readonly snap: boolean;
    readonly gridPx: number;
    readonly neighbours: readonly { readonly x: number; readonly y: number }[];
    /** Alignment tolerance in world units (default 6). */
    readonly tolerance?: number;
  },
): readonly [number, number] {
  const tol = ctx.tolerance ?? ALIGN_SNAP_PX;
  let bx = x;
  let by = y;
  let dxBest = tol + 1;
  let dyBest = tol + 1;
  // Alignment with a neighbour wins over the grid (it is what the user is lining up with).
  for (const n of ctx.neighbours) {
    const dx = Math.abs(n.x - x);
    const dy = Math.abs(n.y - y);
    if (dx <= tol && dx < dxBest) {
      dxBest = dx;
      bx = n.x;
    }
    if (dy <= tol && dy < dyBest) {
      dyBest = dy;
      by = n.y;
    }
  }
  if (ctx.snap && ctx.gridPx > 0) {
    if (dxBest > tol) bx = Math.round(x / ctx.gridPx) * ctx.gridPx;
    if (dyBest > tol) by = Math.round(y / ctx.gridPx) * ctx.gridPx;
  }
  return [bx, by];
}
