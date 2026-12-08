/**
 * Imperative wire renderer: one `<canvas>` (2D context, DPR-aware) under the
 * node layer draws every visible wire per animation frame when something
 * changed (viewport, drag, hover, data). Wire colour is the **resolved** type
 * (07 §8.3, grey "?" when unresolved), width/dash from `PortLook.wire`; the
 * glow is a second, wider low-alpha stroke from the port token (no
 * `shadowBlur`, which is slow); low-FX draws a single stroke. Selected and
 * hovered wires brighten; the wire being dragged shows the drop class
 * (solid / converter preview / dashed explicit / dimmed invalid). Activity
 * pulses (07 §8.3) are driven by tap/values data and off in reduced motion.
 *
 * Culling: only wires whose bounds intersect the visible world rect are
 * stroked; draw cost is O(visible wires) (B2 doc §6).
 *
 * Owner: canvas agent.
 */

import { type DropClass, type EntityId, type PortLook } from '@/model';

import { type Viewport } from '../graphEditorStore';
import { type WireCurve } from './wireGeometry';

export interface WireDraw {
  readonly id: EntityId;
  readonly curve: WireCurve;
  readonly look: PortLook | null;
  readonly selected: boolean;
  readonly hovered: boolean;
  /** Pending (ghost) edge: dashed outline until confirmed (07 §4.5). */
  readonly ghost: 'create' | 'remove' | null;
  /** 1-frame-late data (07 §8.3 rate badge). */
  readonly late: boolean;
  /** Has a diagnostic (red underlay). */
  readonly error: boolean;
}

export interface WireScene {
  readonly viewport: Viewport;
  readonly wires: readonly WireDraw[];
  /** The wire being dragged, with the class of the port under the pointer. */
  readonly dragging: {
    readonly curve: WireCurve;
    readonly look: PortLook | null;
    readonly drop: DropClass | null;
  } | null;
  readonly lowFx: boolean;
  readonly reducedMotion: boolean;
}

export class WireLayer {
  constructor(
    _canvas: HTMLCanvasElement,
    _theme: {
      readonly portColors: Readonly<Record<string, string>>;
      readonly unresolved: string;
      readonly error: string;
    },
  ) {
    throw new Error('owner: canvas agent');
  }

  /** Resizes the backing store (CSS px × DPR). */
  resize(_w: number, _h: number, _dpr: number): void {
    throw new Error('owner: canvas agent');
  }

  /** Draws the scene (call from the frame scheduler; skips when unchanged). */
  draw(_scene: WireScene): void {
    throw new Error('owner: canvas agent');
  }

  /** Activity pulse on a wire (source thumbnail/value changed). */
  pulse(_edge: EntityId, _at: number): void {
    throw new Error('owner: canvas agent');
  }

  dispose(): void {
    throw new Error('owner: canvas agent');
  }
}
