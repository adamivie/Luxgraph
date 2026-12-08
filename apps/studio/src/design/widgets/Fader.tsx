import {
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useId,
  useMemo,
  useRef,
} from 'react';

import { glowFromCss } from '../glow/glow';
import { type GlowSource } from '../glow/GlowDriver';
import { glowInlineStyle, useGlow } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as css from './fader.css';
import { fromNorm, toNorm, type ValueRange } from './valueRange';
import { cx, type DemoState, flag, inlineVars } from './types';
import { useSliderInput } from './useSliderInput';

export interface FaderProps {
  /** Visible name; also the slider's accessible name. */
  readonly label: string;
  /**
   * Shorter visible text when the context already names the owner (a mixer strip shows
   * "Opacity" under its track name); `label` stays the accessible name. Default `label`.
   */
  readonly caption?: string;
  readonly value: number;
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly defaultValue?: number;
  readonly onChange: (value: number) => void;
  readonly onGestureStart?: () => void;
  readonly onGestureEnd?: (committed: boolean) => void;
  readonly format?: (value: number) => string;
  readonly orientation?: 'vertical' | 'horizontal';
  /** Travel in px (07 §7.3: 120 px on a strip). */
  readonly length?: number;
  readonly size?: 'default' | 'show';
  /** Track colour (Document colour). Default `accent.ui`. */
  readonly color?: string;
  /**
   * Live meter for the value fill: its intensity is the track's meter level,
   * its colour the live colour (07 §7.3 / §7.4). Without it the fill sits at `glow.active`.
   */
  readonly meter?: GlowSource | null;
  /** Hardware position when it differs (ghost cap, 07 §16.2), in value units. */
  readonly ghostValue?: number;
  readonly disabled?: boolean;
  readonly hideText?: boolean;
  /**
   * Control badges over the top of the travel (07 §7.3, §4.7): the live
   * override `LiveBadge`, the preemption `HolderChip`. Rendered outside the
   * slider so they keep their own role and name.
   */
  readonly badge?: ReactNode;
  readonly demoState?: DemoState;
  readonly className?: string;
}

const defaultFormat = (v: number): string => (Number.isInteger(v) ? String(v) : v.toFixed(2));

/**
 * Linear fader (07 §7.3): inset well groove, glowing value fill, bevelled cap
 * with grip lines. Drag the cap (relative; Shift = fine) or press the track to
 * jump; wheel, arrow keys, PageUp/PageDown, Home/End; double-click resets.
 */
export function Fader({
  label,
  caption,
  value,
  min = 0,
  max = 1,
  step = 0,
  defaultValue,
  onChange,
  onGestureStart,
  onGestureEnd,
  format = defaultFormat,
  orientation = 'vertical',
  length = 120,
  size = 'default',
  color = tokens.color.accent.ui,
  meter,
  ghostValue,
  disabled = false,
  hideText = false,
  badge,
  demoState,
  className,
}: FaderProps) {
  const range: ValueRange = useMemo(() => ({ min, max, step }), [min, max, step]);
  const rootRef = useRef<HTMLDivElement>(null);
  const capRef = useRef<HTMLDivElement>(null);
  useGlow(rootRef, meter);
  const live = meter !== null && meter !== undefined;

  const pointerToValue = (e: ReactPointerEvent<HTMLElement>): number | null => {
    const capEl = capRef.current;
    if (capEl !== null && e.target instanceof Node && capEl.contains(e.target)) return null;
    const rect = e.currentTarget.getBoundingClientRect();
    const capRect = capEl?.getBoundingClientRect();
    if (orientation === 'vertical') {
      const capH = capRect?.height ?? 0;
      const travel = rect.height - capH;
      return travel <= 0 ? null : fromNorm(1 - (e.clientY - rect.top - capH / 2) / travel, range);
    }
    const capW = capRect?.width ?? 0;
    const travel = rect.width - capW;
    return travel <= 0 ? null : fromNorm((e.clientX - rect.left - capW / 2) / travel, range);
  };

  const { dragging, handlers, wheelRef } = useSliderInput({
    value,
    range,
    defaultValue,
    onChange,
    onGestureStart,
    onGestureEnd,
    axis: orientation,
    pxPerRange: length,
    disabled,
    pointerToValue,
  });
  const labelId = useId();
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  const text = format(value);
  const geometry = inlineVars([
    [css.norm, String(toNorm(value, range))],
    [css.length, `${String(length)}px`],
    ...(ghostValue === undefined ? [] : [[css.ghostNorm, String(toNorm(ghostValue, range))] as const]),
  ]) as CSSProperties;

  return (
    <div
      ref={rootRef}
      className={cx(css.root, css.size[size], className)}
      style={live ? geometry : glowInlineStyle(glow, geometry)}
      data-orientation={orientation}
      data-dragging={flag(dragging)}
      data-disabled={flag(disabled)}
      data-demo-state={demoState}
    >
      <div
        ref={wheelRef}
        role="slider"
        tabIndex={disabled ? -1 : 0}
        aria-labelledby={labelId}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={value}
        aria-valuetext={ghostValue === undefined ? text : `${text}, hardware at ${format(ghostValue)}`}
        aria-orientation={orientation}
        aria-disabled={disabled || undefined}
        className={css.frame}
        {...handlers}
      >
        <div className={css.groove}>
          <div className={css.fill} data-part="fill" />
        </div>
        {ghostValue !== undefined && (
          <>
            <div className={css.ghostLink} aria-hidden="true" />
            <div className={css.ghostCap} aria-hidden="true" data-part="ghost" />
          </>
        )}
        <div ref={capRef} className={css.cap} data-part="cap">
          {[0.3, 0.5, 0.7].map((at) => (
            <span
              key={at}
              className={css.grip}
              style={orientation === 'vertical' ? { top: `${String(at * 100)}%` } : { left: `${String(at * 100)}%` }}
            />
          ))}
        </div>
      </div>
      {badge !== undefined && badge !== null && badge !== false && <div className={css.badgeSlot}>{badge}</div>}
      {hideText ? (
        <span id={labelId} hidden>
          {label}
        </span>
      ) : (
        <span className={css.text}>
          {caption === undefined || caption === label ? (
            <span id={labelId} className={css.label}>
              {label}
            </span>
          ) : (
            <>
              <span id={labelId} hidden>
                {label}
              </span>
              <span className={css.label} aria-hidden="true" title={label}>
                {caption}
              </span>
            </>
          )}
          <span className={css.value} aria-hidden="true">
            {text}
          </span>
        </span>
      )}
    </div>
  );
}
