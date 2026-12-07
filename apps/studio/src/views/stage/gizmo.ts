/**
 * Gizmo drag pipeline (07 §9.2): pointerdown → gesture id → per pointermove a
 * locally predicted transform applied to the emitters' preview geometry in the
 * same frame (`emitterTransform` to the viewport, 07 §9.4) and
 * `SetTransform{group: Gesture(id)}` sent at most every 33 ms with the latest
 * value → pointerup sends the final value and ends the gesture: ONE undo
 * entry. Snapping (grid 0.05 m, 15°, `Ctrl` toggles), world/local (`X`),
 * numeric entry while dragging (`1.5↵`). Locked props refuse (tooltip
 * "Unlock to move").
 *
 * Owner: stage agent.
 */

import { type Transform3 } from '@/model';

export type GizmoMode = 'move' | 'rotate' | 'scale';
export type GizmoAxis = 'x' | 'y' | 'z' | 'xy' | 'yz' | 'xz' | 'screen';

export interface GizmoDragStart {
  readonly mode: GizmoMode;
  readonly axis: GizmoAxis;
  readonly props: readonly string[];
  readonly start: readonly Transform3[];
}

export interface GizmoSink {
  /** Predicted transforms for the viewport (same frame). */
  readonly predict: (props: readonly string[], transforms: readonly Transform3[]) => void;
  /** Throttled engine send inside the gesture (≤ 1 per 33 ms). */
  readonly send: (props: readonly string[], transforms: readonly Transform3[], final: boolean) => Promise<void>;
}

export class GizmoDrag {
  constructor(_start: GizmoDragStart, _sink: GizmoSink, _now: () => number) {
    throw new Error('owner: stage agent');
  }

  readonly move = (_delta: readonly [number, number, number], _snap: boolean): void => {
    throw new Error('owner: stage agent');
  };

  /** Numeric entry while dragging (`1.5↵`): sets the drag amount along the active axis. */
  readonly typeValue = (_text: string): void => {
    throw new Error('owner: stage agent');
  };

  readonly end = (): Promise<void> => {
    throw new Error('owner: stage agent');
  };

  readonly cancel = (): Promise<void> => {
    throw new Error('owner: stage agent');
  };
}
