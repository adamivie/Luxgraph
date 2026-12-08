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

import { type DropClass, type EntityId, type LocalEdit } from '@/model';

import { type GraphSelection, type Interaction, type PortEnd, type Viewport } from '../graphEditorStore';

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
  readonly readOnly: boolean;
  /** Drop class of a wire `from` → `to` (resolved types first). */
  readonly classify: (from: PortEnd, to: PortEnd) => DropClass;
  /** The edge into an input, if any (detach gesture). */
  readonly edgeInto: (end: PortEnd) => EntityId | null;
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
    }
  | { readonly kind: 'palette'; readonly at: readonly [number, number]; readonly fromPort: PortEnd | null }
  | { readonly kind: 'enter-subgraph'; readonly host: EntityId }
  | { readonly kind: 'edge-inspector'; readonly edge: EntityId }
  | { readonly kind: 'refused'; readonly message: string };

export function step(
  _state: Interaction,
  _event: CanvasEvent,
  _ctx: StepContext,
): { readonly interaction: Interaction; readonly effects: readonly Effect[] } {
  throw new Error('owner: canvas agent');
}

/** Snaps a world position to the grid (when enabled) and to aligned neighbour edges (≤ 6 px). */
export function snapPosition(
  _x: number,
  _y: number,
  _ctx: {
    readonly snap: boolean;
    readonly gridPx: number;
    readonly neighbours: readonly { readonly x: number; readonly y: number }[];
  },
): readonly [number, number] {
  throw new Error('owner: canvas agent');
}
