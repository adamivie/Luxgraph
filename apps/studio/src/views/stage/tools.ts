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

import { type NewEntity, type Prop, type PropModel, type Vec3 } from '@/model';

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

export function stepDraw(
  _state: DrawState,
  _event: DrawEvent,
  _snap: { readonly gridM: number; readonly on: boolean },
): DrawResult {
  throw new Error('owner: stage agent');
}
