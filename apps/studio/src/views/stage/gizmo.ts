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

import { type Transform3, type Vec3 } from '@/model';

import { centroid, quatFromAxisAngle, quatMul, quatNormalize, rotateVec } from './xform';

export type GizmoMode = 'move' | 'rotate' | 'scale';
export type GizmoAxis = 'x' | 'y' | 'z' | 'xy' | 'yz' | 'xz' | 'screen';

export interface GizmoDragStart {
  readonly mode: GizmoMode;
  readonly axis: GizmoAxis;
  readonly props: readonly string[];
  readonly start: readonly Transform3[];
  /** Move snap (metres; default 0.05) and rotate snap (degrees; default 15). */
  readonly gridM?: number;
  readonly angleDeg?: number;
}

export interface GizmoSink {
  /** Predicted transforms for the viewport (same frame). */
  readonly predict: (props: readonly string[], transforms: readonly Transform3[]) => void;
  /** Throttled engine send inside the gesture (≤ 1 per 33 ms). */
  readonly send: (props: readonly string[], transforms: readonly Transform3[], final: boolean) => Promise<void>;
  /** Cancels the gesture (`gesture.end {commit: false}`); without it, cancel sends the start transforms. */
  readonly abort?: () => Promise<void>;
}

/** Send interval inside a gesture (≤ 30 Hz, 07 §9.4). */
export const GIZMO_SEND_MS = 33;

const AXIS_VEC: Readonly<Record<'x' | 'y' | 'z', Vec3>> = { x: [1, 0, 0], y: [0, 1, 0], z: [0, 0, 1] };

/** Restricts a world delta to the axis / plane. */
export function constrain(axis: GizmoAxis, d: Vec3): Vec3 {
  switch (axis) {
    case 'x':
      return [d[0], 0, 0];
    case 'y':
      return [0, d[1], 0];
    case 'z':
      return [0, 0, d[2]];
    case 'xy':
      return [d[0], d[1], 0];
    case 'yz':
      return [0, d[1], d[2]];
    case 'xz':
      return [d[0], 0, d[2]];
    case 'screen':
      return d;
  }
}

function snapTo(v: number, step: number): number {
  return step > 0 ? Math.round(v / step) * step : v;
}

/** Applies a drag amount to the start transforms. */
export function applyGizmo(mode: GizmoMode, axis: GizmoAxis, start: readonly Transform3[], amount: Vec3): Transform3[] {
  if (mode === 'move') {
    const d = constrain(axis, amount);
    return start.map((t) => ({
      ...t,
      translation: [t.translation[0] + d[0], t.translation[1] + d[1], t.translation[2] + d[2]],
    }));
  }
  if (mode === 'rotate') {
    const ax =
      axis === 'x' || axis === 'y' || axis === 'z'
        ? AXIS_VEC[axis]
        : axis === 'xy'
          ? AXIS_VEC.z
          : axis === 'yz'
            ? AXIS_VEC.x
            : AXIS_VEC.y;
    const q = quatFromAxisAngle(ax, amount[0]);
    const c = centroid(start);
    return start.map((t) => {
      const rel: Vec3 = [t.translation[0] - c[0], t.translation[1] - c[1], t.translation[2] - c[2]];
      const r = rotateVec(q, rel);
      return {
        ...t,
        translation: [c[0] + r[0], c[1] + r[1], c[2] + r[2]],
        rotation: quatNormalize(quatMul(q, t.rotation)),
      };
    });
  }
  const f = Math.max(0.001, amount[0]);
  const k: Vec3 = axis === 'x' ? [f, 1, 1] : axis === 'y' ? [1, f, 1] : axis === 'z' ? [1, 1, f] : [f, f, f];
  const c = centroid(start);
  return start.map((t) => ({
    ...t,
    translation: [
      c[0] + (t.translation[0] - c[0]) * k[0],
      c[1] + (t.translation[1] - c[1]) * k[1],
      c[2] + (t.translation[2] - c[2]) * k[2],
    ],
    scale: [t.scale[0] * k[0], t.scale[1] * k[1], t.scale[2] * k[2]],
  }));
}

export class GizmoDrag {
  private readonly start: GizmoDragStart;
  private readonly sink: GizmoSink;
  private readonly now: () => number;
  private current: Transform3[];
  private lastSent = -Infinity;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private sentAny = false;
  private done = false;
  private inflight: Promise<void> = Promise.resolve();

  constructor(start: GizmoDragStart, sink: GizmoSink, now: () => number) {
    this.start = start;
    this.sink = sink;
    this.now = now;
    this.current = [...start.start];
  }

  /** The transforms of the last move. */
  get transforms(): readonly Transform3[] {
    return this.current;
  }

  private snapAmount(delta: Vec3, snap: boolean): Vec3 {
    if (!snap) return delta;
    const { mode } = this.start;
    if (mode === 'move') {
      const g = this.start.gridM ?? 0.05;
      return [snapTo(delta[0], g), snapTo(delta[1], g), snapTo(delta[2], g)];
    }
    if (mode === 'rotate') return [snapTo(delta[0], this.start.angleDeg ?? 15), 0, 0];
    return [snapTo(delta[0], 0.05), 0, 0];
  }

  private schedule(): void {
    if (this.done) return;
    const wait = GIZMO_SEND_MS - (this.now() - this.lastSent);
    if (wait <= 0) {
      this.flush(false);
      return;
    }
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.flush(false);
    }, wait);
  }

  private flush(final: boolean): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.lastSent = this.now();
    this.sentAny = true;
    const ts = this.current;
    this.inflight = this.inflight.then(() => this.sink.send(this.start.props, ts, final));
  }

  /** Cumulative drag amount: metres (move), degrees in `[0]` (rotate) or the factor in `[0]` (scale). */
  readonly move = (delta: readonly [number, number, number], snap: boolean): void => {
    if (this.done) return;
    this.current = applyGizmo(this.start.mode, this.start.axis, this.start.start, this.snapAmount(delta, snap));
    this.sink.predict(this.start.props, this.current);
    this.schedule();
  };

  /** Numeric entry while dragging (`1.5↵`): sets the drag amount along the active axis. */
  readonly typeValue = (text: string): void => {
    const v = Number(text.trim().replace(',', '.'));
    if (!Number.isFinite(v)) return;
    const { mode, axis } = this.start;
    if (mode !== 'move') {
      this.move([v, 0, 0], false);
      return;
    }
    const d: Vec3 =
      axis === 'y'
        ? [0, v, 0]
        : axis === 'z'
          ? [0, 0, v]
          : axis === 'yz'
            ? [0, v, v]
            : axis === 'xz'
              ? [v, 0, v]
              : axis === 'xy'
                ? [v, v, 0]
                : axis === 'screen'
                  ? [v, 0, 0]
                  : [v, 0, 0];
    this.move(d, false);
  };

  readonly end = (): Promise<void> => {
    if (this.done) return this.inflight;
    this.done = true;
    this.flush(true);
    return this.inflight;
  };

  readonly cancel = (): Promise<void> => {
    if (this.done) return this.inflight;
    this.done = true;
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.current = [...this.start.start];
    this.sink.predict(this.start.props, this.current);
    const abort = this.sink.abort;
    if (abort !== undefined) this.inflight = this.inflight.then(abort);
    else if (this.sentAny)
      this.inflight = this.inflight.then(() => this.sink.send(this.start.props, this.current, true));
    return this.inflight;
  };
}
