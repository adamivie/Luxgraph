import { type ReactNode, useId, useMemo } from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import { arcPath, KNOB_START_DEG, KNOB_SWEEP_DEG, knobAngle } from './geometry';
import * as css from './knob.css';
import { toNorm, type ValueRange } from './valueRange';
import { cx, type DemoState, flag } from './types';
import { useSliderInput } from './useSliderInput';

export interface KnobProps {
  /** Visible name; also the slider's accessible name. */
  readonly label: string;
  /**
   * Shorter visible text when the context already names the owner (a mixer strip shows
   * "Intensity" under its track name); `label` stays the accessible name. Default `label`.
   */
  readonly caption?: string;
  readonly value: number;
  readonly min?: number;
  readonly max?: number;
  /** Snap step; 0 = continuous. */
  readonly step?: number;
  /** Double-click resets to this value. */
  readonly defaultValue?: number;
  readonly onChange: (value: number) => void;
  readonly onGestureStart?: () => void;
  readonly onGestureEnd?: (committed: boolean) => void;
  /** Value in native units for display and `aria-valuetext` ("72 %"). */
  readonly format?: (value: number) => string;
  /** Track / parameter colour (Document colour). Default `accent.ui`. */
  readonly color?: string;
  /** Arc grows from the centre (pan, bipolar params). */
  readonly bipolar?: boolean;
  readonly size?: 'compact' | 'default' | 'show' | 'large';
  readonly disabled?: boolean;
  /** Badges (07 §7.3): live override `L` (also raises the arc glow to `glow.active`), mapped `⇄`, automated `A`. */
  readonly liveOverride?: boolean;
  readonly mapped?: boolean;
  readonly automated?: boolean;
  /** Hide the label/value text (dense layouts that label elsewhere). */
  readonly hideText?: boolean;
  /**
   * Interactive badges (the live override `LiveBadge`, a preemption
   * `HolderChip`); when given they replace the static `L` badge.
   */
  readonly badge?: ReactNode;
  readonly demoState?: DemoState;
  readonly className?: string;
}

const defaultFormat = (v: number): string => (Number.isInteger(v) ? String(v) : v.toFixed(2));

/** Geometry of the SVG viewBox (0–100); the CSS box scales it. */
const VIEW = 100;
const R = 39;

/**
 * Rotary control (07 §7.3 knob): well track, glowing value arc, brushed-metal
 * cap with specular and pointer. Vertical drag (Shift = fine), wheel, arrow
 * keys / PageUp / PageDown / Home / End, double-click to reset; ARIA slider.
 */
export function Knob({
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
  color = tokens.color.accent.ui,
  bipolar = false,
  size = 'default',
  disabled = false,
  liveOverride = false,
  mapped = false,
  automated = false,
  hideText = false,
  badge,
  demoState,
  className,
}: KnobProps) {
  const range: ValueRange = useMemo(() => ({ min, max, step }), [min, max, step]);
  const { dragging, handlers, wheelRef } = useSliderInput({
    value,
    range,
    defaultValue,
    onChange,
    onGestureStart,
    onGestureEnd,
    axis: 'vertical',
    pxPerRange: tokens.interaction.dragPxPerRange,
    disabled,
  });
  const labelId = useId();
  const norm = toNorm(value, range);
  const angle = knobAngle(norm);
  const origin = bipolar ? 0 : KNOB_START_DEG;
  const c = VIEW / 2;
  const glow = useMemo(
    () => glowFromCss(color, liveOverride ? tokens.glow.level.active : tokens.glow.level.idle),
    [color, liveOverride],
  );
  const text = format(value);
  const valueText = [text, liveOverride && 'live override', mapped && 'mapped', automated && 'automated']
    .filter(Boolean)
    .join(', ');

  return (
    <div
      className={cx(css.root, css.size[size], className)}
      style={glowInlineStyle(glow)}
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
        aria-valuetext={valueText}
        aria-orientation="vertical"
        aria-disabled={disabled || undefined}
        className={css.control}
        {...handlers}
      >
        <svg className={css.arcs} viewBox={`0 0 ${String(VIEW)} ${String(VIEW)}`} aria-hidden="true">
          <path
            className={css.trackShade}
            d={arcPath(c, c, R, KNOB_START_DEG, KNOB_START_DEG + KNOB_SWEEP_DEG)}
            strokeWidth={9}
          />
          <path
            className={css.trackLight}
            d={arcPath(c, c + 2.5, R, KNOB_START_DEG, KNOB_START_DEG + KNOB_SWEEP_DEG)}
            strokeWidth={1.5}
          />
          <path className={css.valueArc} d={arcPath(c, c, R, origin, angle)} strokeWidth={7} data-part="value-arc" />
        </svg>
        <div className={css.capBody} data-part="cap">
          <div className={css.brush} style={{ transform: `rotate(${String(angle)}deg)` }}>
            <span className={css.pointer} />
          </div>
          <div className={css.spec} />
        </div>
      </div>
      {hideText ? (
        <span id={labelId} hidden>
          {label}
        </span>
      ) : (
        <>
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
        </>
      )}
      {badge !== undefined && badge !== null && badge !== false && <span className={css.badges}>{badge}</span>}
      {((liveOverride && badge === undefined) || mapped || automated) && (
        <span className={css.badges} aria-hidden="true">
          {liveOverride && badge === undefined && (
            <span className={css.badge} data-badge="live">
              L
            </span>
          )}
          {mapped && (
            <span className={css.badge} data-badge="mapped">
              ⇄
            </span>
          )}
          {automated && (
            <span className={css.badge} data-badge="automated">
              A
            </span>
          )}
        </span>
      )}
    </div>
  );
}
