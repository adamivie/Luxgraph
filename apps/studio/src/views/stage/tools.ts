/**
 * Stage tools (07 §9.2) with their keys, and the place/draw tool state
 * machines: place prop (ghost on floor/scenery raycast, click to place →
 * `AddProp`), draw polyline (click points with snapping, Enter finishes →
 * `AddProp{Polyline}`), draw matrix (drag a rectangle on a view plane, W×H and
 * wiring picture → `AddProp{Matrix}`), measure (distance + pixel spacing),
 * paint selection (brush → `AddSubProp`/`SaveSelection`).
 *
 * Owner: stage agent.
 */

import { defaultModel, MODEL_LABELS, type NewEntity, type Prop, type PropModel, type Vec3 } from '@/model';

export type StageTool = 'select' | 'move' | 'rotate' | 'scale' | 'place' | 'polyline' | 'matrix' | 'measure' | 'paint';

export interface ToolInfo {
  readonly id: StageTool;
  readonly label: string;
  readonly glyph: string;
  readonly key: string;
}

export const STAGE_TOOLS: readonly ToolInfo[] = [
  { id: 'select', label: 'Select', glyph: '⬚', key: 'V' },
  { id: 'move', label: 'Move', glyph: '✥', key: 'W' },
  { id: 'rotate', label: 'Rotate', glyph: '⟳', key: 'E' },
  { id: 'scale', label: 'Scale', glyph: '⤢', key: 'R' },
  { id: 'place', label: 'Place prop', glyph: '＋', key: 'A' },
  { id: 'polyline', label: 'Draw polyline', glyph: '〰', key: 'D' },
  { id: 'matrix', label: 'Draw matrix', glyph: '▦', key: 'M' },
  { id: 'measure', label: 'Measure', glyph: '⟷', key: 'U' },
  { id: 'paint', label: 'Paint selection', glyph: '◍', key: 'B' },
];

export type DrawState =
  | { readonly t: 'idle' }
  | { readonly t: 'placing'; readonly model: PropModel; readonly at: Vec3 | null }
  | {
      readonly t: 'polyline';
      readonly points: readonly Vec3[];
      readonly cursor: Vec3 | null;
      readonly spacingM: number;
    }
  | {
      readonly t: 'matrix';
      readonly from: Vec3 | null;
      readonly to: Vec3 | null;
      readonly w: number;
      readonly h: number;
    }
  | { readonly t: 'measure'; readonly a: Vec3 | null; readonly b: Vec3 | null };

export type DrawEvent =
  | { readonly t: 'move'; readonly at: Vec3 }
  | { readonly t: 'click'; readonly at: Vec3 }
  | { readonly t: 'enter' }
  | { readonly t: 'escape' }
  | { readonly t: 'backspace' };

export interface DrawResult {
  readonly state: DrawState;
  /** A finished prop to add (`AddProp`), if the event completed one. */
  readonly create: NewEntity<Prop, 'name' | 'model'> | null;
}

/** Snaps a point to the grid (when on). */
export function snapPoint(p: Vec3, snap: { readonly gridM: number; readonly on: boolean }): Vec3 {
  if (!snap.on || snap.gridM <= 0) return p;
  const g = snap.gridM;
  const r = (v: number): number => Math.round(Math.round(v / g) * g * 1e6) / 1e6;
  return [r(p[0]), r(p[1]), r(p[2])];
}

const IDENTITY_ROT = [0, 0, 0, 1] as const;

function at(t: Vec3): NonNullable<NewEntity<Prop, 'name' | 'model'>['transform']> {
  return { translation: t, rotation: IDENTITY_ROT, scale: [1, 1, 1] };
}

/** Initial state for a tool. */
export function initialDraw(tool: StageTool, placeModel: PropModel = defaultModel('Line')): DrawState {
  switch (tool) {
    case 'place':
      return { t: 'placing', model: placeModel, at: null };
    case 'polyline':
      return { t: 'polyline', points: [], cursor: null, spacingM: 1 / 30 };
    case 'matrix':
      return { t: 'matrix', from: null, to: null, w: 32, h: 16 };
    case 'measure':
      return { t: 'measure', a: null, b: null };
    case 'select':
    case 'move':
    case 'rotate':
    case 'scale':
    case 'paint':
      return { t: 'idle' };
  }
}

/** Distance between two points (measure tool readout). */
export function distance(a: Vec3, b: Vec3): number {
  return Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
}

function polylineProp(points: readonly Vec3[], spacingM: number): NewEntity<Prop, 'name' | 'model'> {
  const origin = points[0] ?? [0, 0, 0];
  return {
    name: 'Polyline',
    model: {
      type: 'Polyline',
      vertices: points.map((p) => ({
        p: [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]],
        handle_in: null,
        handle_out: null,
        break_after: false,
      })),
      node_assignment: { Pitch: { pitch_m: spacingM } },
      corner_nodes: 'None',
      strings: [],
    },
    transform: at(origin),
  };
}

function matrixProp(from: Vec3, to: Vec3, w: number, h: number): NewEntity<Prop, 'name' | 'model'> | null {
  const sx = Math.abs(to[0] - from[0]);
  const sy = Math.abs(to[1] - from[1]);
  if (sx < 1e-3 || sy < 1e-3 || w < 1 || h < 1) return null;
  const base = defaultModel('Matrix');
  if (base.type !== 'Matrix') return null;
  return {
    name: 'Matrix',
    model: { ...base, layout: { strings: h, nodes_per_string: w, strands_per_string: 1 }, size_m: [sx, sy] },
    transform: at([(from[0] + to[0]) / 2, (from[1] + to[1]) / 2, (from[2] + to[2]) / 2]),
  };
}

export function stepDraw(
  state: DrawState,
  event: DrawEvent,
  snap: { readonly gridM: number; readonly on: boolean },
): DrawResult {
  const none = (s: DrawState): DrawResult => ({ state: s, create: null });
  if (event.t === 'escape') return none({ t: 'idle' });
  switch (state.t) {
    case 'idle':
      return none(state);
    case 'placing': {
      if (event.t === 'move') return none({ ...state, at: snapPoint(event.at, snap) });
      if (event.t === 'click') {
        const p = snapPoint(event.at, snap);
        return {
          state: { ...state, at: p },
          create: { name: MODEL_LABELS[state.model.type], model: state.model, transform: at(p) },
        };
      }
      return none(state);
    }
    case 'polyline': {
      if (event.t === 'move') return none({ ...state, cursor: snapPoint(event.at, snap) });
      if (event.t === 'click') return none({ ...state, points: [...state.points, snapPoint(event.at, snap)] });
      if (event.t === 'backspace') return none({ ...state, points: state.points.slice(0, -1) });
      // enter
      if (state.points.length < 2) return none(state);
      return { state: { ...state, points: [], cursor: null }, create: polylineProp(state.points, state.spacingM) };
    }
    case 'matrix': {
      if (event.t === 'move') return none(state.from === null ? state : { ...state, to: snapPoint(event.at, snap) });
      if (event.t === 'click') {
        const p = snapPoint(event.at, snap);
        if (state.from === null) return none({ ...state, from: p, to: p });
        const create = matrixProp(state.from, p, state.w, state.h);
        return { state: { ...state, from: null, to: null }, create };
      }
      if (event.t === 'backspace') return none({ ...state, from: null, to: null });
      if (state.from !== null && state.to !== null) {
        const create = matrixProp(state.from, state.to, state.w, state.h);
        return { state: { ...state, from: null, to: null }, create };
      }
      return none(state);
    }
    case 'measure': {
      if (event.t === 'click') {
        const p = snapPoint(event.at, snap);
        if (state.a === null || state.b !== null) return none({ t: 'measure', a: p, b: null });
        return none({ ...state, b: p });
      }
      if (event.t === 'backspace') return none({ t: 'measure', a: null, b: null });
      return none(state);
    }
  }
}
