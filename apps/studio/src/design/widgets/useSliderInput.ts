import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';

import { tokens } from '../tokens';
import { dragValue, keyboardValue, snap, type ValueRange, wheelValue } from './valueRange';

/**
 * Pointer / keyboard / wheel input for continuous controls (07 §7.3, §22.1,
 * §4.7). Every change is bracketed by a gesture so the state layer can open
 * and close an edit/show gesture (`live.begin` … `live.end`):
 *
 * - drag: `pointerdown` starts, `pointerup`/`pointercancel` ends (committed);
 *   Escape during a drag restores the start value and ends uncommitted;
 *   Shift switches to fine mode mid-drag without a jump (the anchor moves);
 * - keyboard: each key press is a one-step gesture;
 * - wheel: an implicit gesture that ends after `interaction.wheelGestureIdleMs`
 *   without wheel events;
 * - double-click: resets to `defaultValue` (one-step gesture).
 */
export interface SliderInputOptions {
  readonly value: number;
  readonly range: ValueRange;
  readonly defaultValue?: number | undefined;
  readonly onChange: (value: number) => void;
  readonly onGestureStart?: (() => void) | undefined;
  /** `committed` is false when the gesture was cancelled (Escape) and the start value restored. */
  readonly onGestureEnd?: ((committed: boolean) => void) | undefined;
  /** Drag axis; vertical drags increase upwards. */
  readonly axis: 'vertical' | 'horizontal';
  /** Pixels of drag for the full range. */
  readonly pxPerRange: number;
  readonly disabled?: boolean | undefined;
  /**
   * Absolute positioning (fader track click): maps a pointer-down to a value,
   * or `null` to grab relatively (cap drag, knobs).
   */
  readonly pointerToValue?: ((e: ReactPointerEvent<HTMLElement>) => number | null) | undefined;
}

export interface SliderInput {
  /** True while a pointer drag is in progress (drives the "active" visual state). */
  readonly dragging: boolean;
  readonly handlers: {
    readonly onPointerDown: (e: ReactPointerEvent<HTMLElement>) => void;
    readonly onPointerMove: (e: ReactPointerEvent<HTMLElement>) => void;
    readonly onPointerUp: (e: ReactPointerEvent<HTMLElement>) => void;
    readonly onPointerCancel: (e: ReactPointerEvent<HTMLElement>) => void;
    readonly onKeyDown: (e: ReactKeyboardEvent<HTMLElement>) => void;
    readonly onDoubleClick: () => void;
  };
  /** Attach to the element that receives wheel events (a non-passive listener is needed to stop page scroll). */
  readonly wheelRef: (el: HTMLElement | null) => void;
}

interface Drag {
  readonly pointerId: number;
  readonly startValue: number;
  anchorValue: number;
  anchorPos: number;
  fine: boolean;
  /**
   * Pixels per full range, fixed at pointerdown. A layout change during the
   * drag (a banner appearing, a panel resizing the fader) must not rescale the
   * distance the pointer has already travelled: the value would jump under a
   * still pointer and a full-length drag would stop short of the end.
   */
  readonly pxPerRange: number;
}

export function useSliderInput(options: SliderInputOptions): SliderInput {
  const opts = useRef(options);
  useLayoutEffect(() => {
    opts.current = options;
  });
  /** Latest value we emitted or were given: events between renders must build on it. */
  const current = useRef(options.value);
  useLayoutEffect(() => {
    current.current = options.value;
  }, [options.value]);

  const drag = useRef<Drag | null>(null);
  const [dragging, setDragging] = useState(false);
  const wheelTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const emit = useCallback((v: number) => {
    if (v === current.current) return;
    current.current = v;
    opts.current.onChange(v);
  }, []);

  const oneShot = useCallback(
    (v: number) => {
      if (v === current.current) return;
      opts.current.onGestureStart?.();
      emit(v);
      opts.current.onGestureEnd?.(true);
    },
    [emit],
  );

  const endWheelGesture = useCallback(() => {
    if (wheelTimer.current === null) return;
    clearTimeout(wheelTimer.current);
    wheelTimer.current = null;
    opts.current.onGestureEnd?.(true);
  }, []);

  const axisPos = (e: { clientX: number; clientY: number }): number =>
    opts.current.axis === 'vertical' ? -e.clientY : e.clientX;

  const finishDrag = useCallback((el: HTMLElement | null, committed: boolean) => {
    const d = drag.current;
    if (d === null) return;
    drag.current = null;
    setDragging(false);
    if (el?.hasPointerCapture(d.pointerId) === true) el.releasePointerCapture(d.pointerId);
    opts.current.onGestureEnd?.(committed);
  }, []);

  const handlers: SliderInput['handlers'] = {
    onPointerDown: (e) => {
      const o = opts.current;
      if (o.disabled === true || e.button !== 0 || drag.current !== null) return;
      e.preventDefault();
      e.currentTarget.focus({ preventScroll: true });
      endWheelGesture();
      e.currentTarget.setPointerCapture(e.pointerId);
      o.onGestureStart?.();
      const startValue = current.current;
      const absolute = o.pointerToValue?.(e) ?? null;
      if (absolute !== null) emit(snap(absolute, o.range));
      drag.current = {
        pointerId: e.pointerId,
        startValue,
        anchorValue: current.current,
        anchorPos: axisPos(e),
        fine: e.shiftKey,
        pxPerRange: o.pxPerRange,
      };
      setDragging(true);
    },
    onPointerMove: (e) => {
      const d = drag.current;
      if (d?.pointerId !== e.pointerId) return;
      const o = opts.current;
      if (e.shiftKey !== d.fine) {
        d.anchorValue = current.current;
        d.anchorPos = axisPos(e);
        d.fine = e.shiftKey;
      }
      emit(dragValue(d.anchorValue, axisPos(e) - d.anchorPos, o.range, d.pxPerRange, d.fine));
    },
    onPointerUp: (e) => {
      if (drag.current?.pointerId !== e.pointerId) return;
      finishDrag(e.currentTarget, true);
    },
    onPointerCancel: (e) => {
      if (drag.current?.pointerId !== e.pointerId) return;
      finishDrag(e.currentTarget, true);
    },
    onKeyDown: (e) => {
      const o = opts.current;
      if (o.disabled === true) return;
      if (drag.current !== null) {
        if (e.key === 'Escape') {
          e.preventDefault();
          emit(drag.current.startValue);
          finishDrag(e.currentTarget, false);
        }
        return;
      }
      const next = keyboardValue({ key: e.key, shiftKey: e.shiftKey }, current.current, o.range);
      if (next === null) return;
      e.preventDefault();
      oneShot(next);
    },
    onDoubleClick: () => {
      const o = opts.current;
      if (o.disabled === true || o.defaultValue === undefined) return;
      oneShot(snap(o.defaultValue, o.range));
    },
  };

  const wheelCleanup = useRef<(() => void) | null>(null);
  const wheelRef = useCallback(
    (el: HTMLElement | null) => {
      wheelCleanup.current?.();
      wheelCleanup.current = null;
      if (el === null) return;
      const onWheel = (e: WheelEvent): void => {
        const o = opts.current;
        if (o.disabled === true || drag.current !== null || e.deltaY === 0) return;
        e.preventDefault();
        if (wheelTimer.current === null) o.onGestureStart?.();
        else clearTimeout(wheelTimer.current);
        wheelTimer.current = setTimeout(endWheelGesture, tokens.interaction.wheelGestureIdleMs);
        emit(wheelValue(current.current, e.deltaY, o.range, e.shiftKey));
      };
      el.addEventListener('wheel', onWheel, { passive: false });
      wheelCleanup.current = () => {
        el.removeEventListener('wheel', onWheel);
      };
    },
    [emit, endWheelGesture],
  );

  // Close an open wheel gesture on unmount so the state layer never leaks one.
  useEffect(() => endWheelGesture, [endWheelGesture]);

  return { dragging, handlers, wheelRef };
}
