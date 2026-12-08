import {
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
} from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import { fromNorm, toNorm, type ValueRange } from './valueRange';
import * as css from './slider.css';
import { cx, type DemoState, flag, inlineVars } from './types';
import { useSliderInput } from './useSliderInput';

export interface SliderProps {
  /** Visible label and accessible name. */
  readonly label: string;
  readonly value: number;
  readonly min: number;
  readonly max: number;
  /** Snap increment; 0 / omitted means continuous. */
  readonly step?: number;
  /** Every change during a gesture (drag, key, wheel). */
  readonly onChange: (value: number) => void;
  /** Once per committed gesture with the final value (not after Escape). */
  readonly onCommit?: (value: number) => void;
  readonly onGestureStart?: () => void;
  /** Double-click resets to this value. */
  readonly defaultValue?: number;
  /** `aria-valuetext` / visible readout. */
  readonly format?: (value: number) => string;
  readonly disabled?: boolean;
  /** Track width in px. Default 160. */
  readonly width?: number;
  /** Hide the visible label (the context names the control); it stays the accessible name. */
  readonly hideLabel?: boolean;
  /** Fill colour. Default `accent.ui`. */
  readonly color?: string;
  readonly demoState?: DemoState;
  readonly className?: string;
}

const defaultFormat = (v: number): string => (Number.isInteger(v) ? String(v) : v.toFixed(2));

/**
 * Horizontal slider / scrubber (07 §7.3 fader recipe laid flat): inset groove
 * well, glowing value fill, bevelled cap. Press the groove to jump, drag the
 * cap (Shift = fine), wheel; arrows ± step, PageUp/PageDown × 10, Home/End;
 * Escape during a drag restores the start value; double-click resets.
 * Used for the walk-pixels scrubber (09 C.4), the matrix wiring walk
 * (07 §9.5), exposure, bulb size and test level (no cap below full).
 */
export function Slider({
  label,
  value,
  min,
  max,
  step = 0,
  onChange,
  onCommit,
  onGestureStart,
  defaultValue,
  format = defaultFormat,
  disabled = false,
  width = 160,
  hideLabel = false,
  color = tokens.color.accent.ui,
  demoState,
  className,
}: SliderProps): ReactNode {
  const range: ValueRange = useMemo(() => ({ min, max, step }), [min, max, step]);
  const capRef = useRef<HTMLSpanElement>(null);
  const latest = useRef(value);
  useLayoutEffect(() => {
    latest.current = value;
  }, [value]);

  const pointerToValue = (e: ReactPointerEvent<HTMLElement>): number | null => {
    const capEl = capRef.current;
    if (capEl !== null && e.target instanceof Node && capEl.contains(e.target)) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const capW = capEl?.getBoundingClientRect().width ?? 0;
    const travel = rect.width - capW;
    return travel <= 0 ? null : fromNorm((e.clientX - rect.left - capW / 2) / travel, range);
  };

  const { dragging, handlers, wheelRef } = useSliderInput({
    value,
    range,
    defaultValue,
    onChange: (v) => {
      latest.current = v;
      onChange(v);
    },
    onGestureStart,
    onGestureEnd: (committed) => {
      if (committed) onCommit?.(latest.current);
    },
    axis: 'horizontal',
    pxPerRange: width,
    disabled,
    pointerToValue,
  });

  const labelId = useId();
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  const text = format(value);
  const geometry = inlineVars([
    [css.norm, String(toNorm(value, range))],
    [css.width, `${String(width)}px`],
  ]) as CSSProperties;

  return (
    <span
      className={cx(css.root, className)}
      style={glowInlineStyle(glow, geometry)}
      data-dragging={flag(dragging)}
      data-disabled={flag(disabled)}
      data-demo-state={demoState}
    >
      <span id={labelId} className={css.label} hidden={hideLabel}>
        {label}
      </span>
      <span
        ref={wheelRef}
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-labelledby={labelId}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={value}
        aria-valuetext={text}
        aria-orientation="horizontal"
        aria-disabled={disabled || undefined}
        className={css.frame}
        {...handlers}
      >
        <span className={css.groove}>
          <span className={css.fill} data-part="fill" />
        </span>
        <span ref={capRef} className={css.cap} data-part="cap">
          <span className={css.grip} />
        </span>
      </span>
      <span className={css.readout} aria-hidden="true">
        {text}
      </span>
    </span>
  );
}
