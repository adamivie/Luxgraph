import { type KeyboardEvent, type PointerEvent, useId, useMemo, useRef, useState } from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as dialCss from './angleDial.css';
import { arcPath } from './geometry';
import * as css from './knob.css';
import { cx, type DemoState, flag } from './types';

export interface AngleDialProps {
  /** Accessible name. */
  readonly label: string;
  /** Angle in degrees (may exceed one turn when the range allows it). */
  readonly value: number;
  /** Range in degrees (the param's own range; default one turn). */
  readonly min?: number;
  readonly max?: number;
  /** Keyboard step in degrees (Shift = step / 10, PageUp/PageDown = 15°). */
  readonly step?: number;
  /** Double-click resets to it. */
  readonly defaultValue?: number;
  readonly onChange: (value: number) => void;
  readonly onGestureStart?: () => void;
  readonly onGestureEnd?: (committed: boolean) => void;
  readonly color?: string;
  readonly size?: 'compact' | 'default' | 'show';
  readonly disabled?: boolean;
  readonly demoState?: DemoState;
  readonly className?: string;
}

const VIEW = 100;
const R = 39;
const PAGE_DEG = 15;

/** Signed shortest difference `b − a` in degrees, in (−180, 180]. */
export function angleDelta(a: number, b: number): number {
  const d = ((((b - a) % 360) + 540) % 360) - 180;
  return d === -180 ? 180 : d;
}

/** Compass angle (0° up, clockwise) of a point relative to a centre. */
export function pointerAngle(dx: number, dy: number): number {
  return ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

function fmt(v: number): string {
  const r = Math.round(v * 10) / 10;
  return `${Number.isInteger(r) ? String(r) : r.toFixed(1)}°`;
}

/**
 * Circular angle dial (07 §8.7 `angle` params): the knob cap in 360° mode,
 * 0° at the top, clockwise. Dragging follows the pointer around the centre
 * and accumulates across turns (within `min`…`max`); arrow keys ± step
 * (Shift = fine), PageUp/PageDown ± 15°, Home/End to the range ends,
 * double-click resets. ARIA slider with the value in degrees.
 */
export function AngleDial({
  label,
  value,
  min = 0,
  max = 360,
  step = 1,
  defaultValue,
  onChange,
  onGestureStart,
  onGestureEnd,
  color = tokens.color.accent.ui,
  size = 'default',
  disabled = false,
  demoState,
  className,
}: AngleDialProps) {
  const labelId = useId();
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ last: number; value: number } | null>(null);
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.idle), [color]);
  const turn = ((value % 360) + 360) % 360;
  const c = VIEW / 2;

  const centreAngle = (e: PointerEvent<HTMLDivElement>): number => {
    const r = e.currentTarget.getBoundingClientRect();
    return pointerAngle(e.clientX - (r.left + r.width / 2), e.clientY - (r.top + r.height / 2));
  };

  const set = (v: number): void => {
    const next = clamp(v, min, max);
    if (next !== value) onChange(next);
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>): void => {
    if (disabled || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { last: centreAngle(e), value };
    setDragging(true);
    onGestureStart?.();
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>): void => {
    const d = drag.current;
    if (d === null) return;
    const a = centreAngle(e);
    d.value = clamp(d.value + angleDelta(d.last, a), min, max);
    d.last = a;
    if (d.value !== value) onChange(d.value);
  };
  const end = (committed: boolean): void => {
    if (drag.current === null) return;
    drag.current = null;
    setDragging(false);
    onGestureEnd?.(committed);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    if (disabled) return;
    const fine = e.shiftKey ? step / 10 : step;
    let next: number;
    switch (e.key) {
      case 'ArrowUp':
      case 'ArrowRight':
        next = value + fine;
        break;
      case 'ArrowDown':
      case 'ArrowLeft':
        next = value - fine;
        break;
      case 'PageUp':
        next = value + PAGE_DEG;
        break;
      case 'PageDown':
        next = value - PAGE_DEG;
        break;
      case 'Home':
        next = min;
        break;
      case 'End':
        next = max;
        break;
      default:
        return;
    }
    e.preventDefault();
    onGestureStart?.();
    set(next);
    onGestureEnd?.(true);
  };

  return (
    <div
      className={cx(css.root, css.size[size], className)}
      style={glowInlineStyle(glow)}
      data-dragging={flag(dragging)}
      data-disabled={flag(disabled)}
      data-demo-state={demoState}
    >
      <div
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-labelledby={labelId}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={value}
        aria-valuetext={fmt(value)}
        aria-disabled={disabled || undefined}
        className={cx(css.control, dialCss.control)}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={() => {
          end(true);
        }}
        onPointerCancel={() => {
          end(false);
        }}
        onLostPointerCapture={() => {
          end(true);
        }}
        onDoubleClick={() => {
          if (disabled || defaultValue === undefined) return;
          onGestureStart?.();
          set(defaultValue);
          onGestureEnd?.(true);
        }}
        onKeyDown={onKeyDown}
      >
        <svg className={css.arcs} viewBox={`0 0 ${String(VIEW)} ${String(VIEW)}`} aria-hidden="true">
          <circle className={css.trackShade} cx={c} cy={c} r={R} strokeWidth={9} />
          {[0, 90, 180, 270].map((t) => (
            <line
              key={t}
              className={dialCss.tick}
              x1={c}
              y1={c - R - 6}
              x2={c}
              y2={c - R + 4}
              transform={`rotate(${String(t)} ${String(c)} ${String(c)})`}
            />
          ))}
          {turn > 0.05 && (
            <path
              className={css.valueArc}
              d={arcPath(c, c, R, 0, Math.min(turn, 359.9))}
              strokeWidth={7}
              data-part="value-arc"
            />
          )}
        </svg>
        <div className={css.capBody} data-part="cap">
          <div className={css.brush} style={{ transform: `rotate(${String(turn)}deg)` }}>
            <span className={css.pointer} />
          </div>
          <div className={css.spec} />
        </div>
      </div>
      <span id={labelId} hidden>
        {label}
      </span>
    </div>
  );
}
