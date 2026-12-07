import { type KeyboardEvent, type PointerEvent, useRef, useState } from 'react';

import * as css from './dock.css';

export interface SplitterProps {
  readonly label: string;
  /** `vertical` separates side by side areas (drag horizontally). */
  readonly orientation: 'vertical' | 'horizontal';
  readonly value: number;
  readonly min: number;
  readonly max: number;
  /** +1 when dragging right/down grows the area, -1 when it shrinks it. */
  readonly direction: 1 | -1;
  readonly onResize: (size: number) => void;
  readonly onToggle?: () => void;
  readonly controls?: string;
}

const STEP = 16;
const BIG_STEP = 64;

/**
 * Resizable split (07 §6.3 docking): a focusable `separator` with pointer drag
 * and keyboard resizing (arrows, Shift for larger steps, Home/End, Enter to
 * collapse/expand).
 */
export function Splitter({
  label,
  orientation,
  value,
  min,
  max,
  direction,
  onResize,
  onToggle,
  controls,
}: SplitterProps) {
  const drag = useRef<{ readonly pointer: number; readonly origin: number; readonly start: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const axis = (e: PointerEvent): number => (orientation === 'vertical' ? e.clientX : e.clientY);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    const step = e.shiftKey ? BIG_STEP : STEP;
    const grow = orientation === 'vertical' ? ['ArrowRight', 'ArrowLeft'] : ['ArrowDown', 'ArrowUp'];
    let next: number | null = null;
    if (e.key === grow[0]) next = value + step * direction;
    else if (e.key === grow[1]) next = value - step * direction;
    else if (e.key === 'Home') next = min;
    else if (e.key === 'End') next = max;
    else if (e.key === 'Enter' && onToggle !== undefined) {
      e.preventDefault();
      onToggle();
      return;
    }
    if (next === null) return;
    e.preventDefault();
    onResize(Math.min(max, Math.max(min, next)));
  };

  return (
    <div
      role="separator"
      tabIndex={0}
      aria-label={label}
      aria-orientation={orientation}
      aria-valuenow={Math.round(value)}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-controls={controls}
      className={css.splitter}
      data-dragging={dragging || undefined}
      onKeyDown={onKeyDown}
      onDoubleClick={onToggle}
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { pointer: e.pointerId, origin: axis(e), start: value };
        setDragging(true);
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (d?.pointer !== e.pointerId) return;
        onResize(Math.min(max, Math.max(min, d.start + (axis(e) - d.origin) * direction)));
      }}
      onPointerUp={(e) => {
        if (drag.current?.pointer !== e.pointerId) return;
        drag.current = null;
        setDragging(false);
        if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
      }}
      onPointerCancel={() => {
        drag.current = null;
        setDragging(false);
      }}
    />
  );
}
