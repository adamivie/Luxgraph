import { type ReactNode } from 'react';

import { cx } from './types';
import { ValueField } from './ValueField';
import * as css from './vec3.css';

export interface Vec3FieldProps {
  /** Accessible name of the group; each axis is named `${label} X/Y/Z`. */
  readonly label: string;
  /** Storage values (metres, degrees, factor); `null` = mixed across a multi-selection. */
  readonly value: readonly [number | null, number | null, number | null];
  readonly unit: 'm' | 'deg' | 'x';
  /** Display units for lengths (03 `display_units`); storage stays metres. */
  readonly displayUnits?: 'metric' | 'imperial';
  /** Step in display units. Default: 0.01 m / 0.01 ft, 1°, 0.01×. */
  readonly step?: number;
  /** One axis changed; `value` is in storage units. */
  readonly onChange: (axis: 0 | 1 | 2, value: number) => void;
  /** A committed gesture ended (drag released, value typed, key step). */
  readonly onCommit?: () => void;
  readonly onGestureStart?: () => void;
  readonly disabled?: boolean;
  readonly className?: string;
}

const AXES = [
  { name: 'X', key: 'x' },
  { name: 'Y', key: 'y' },
  { name: 'Z', key: 'z' },
] as const;

/** Field bounds (display units): far beyond any rig, finite so scrub and steps work. */
const VEC_LIMIT = 1_000_000;

/** Metres per foot (exact, international foot). */
export const M_PER_FT = 0.3048;

interface UnitSpec {
  readonly suffix: string;
  readonly toDisplay: (v: number) => number;
  readonly fromDisplay: (v: number) => number;
  readonly step: number;
  readonly min?: number;
}

export function vec3Unit(unit: Vec3FieldProps['unit'], displayUnits: 'metric' | 'imperial'): UnitSpec {
  switch (unit) {
    case 'm':
      return displayUnits === 'imperial'
        ? { suffix: 'ft', toDisplay: (v) => v / M_PER_FT, fromDisplay: (v) => v * M_PER_FT, step: 0.01 }
        : { suffix: 'm', toDisplay: (v) => v, fromDisplay: (v) => v, step: 0.01 };
    case 'deg':
      return { suffix: '°', toDisplay: (v) => v, fromDisplay: (v) => v, step: 1 };
    case 'x':
      return { suffix: '×', toDisplay: (v) => v, fromDisplay: (v) => v, step: 0.01 };
  }
}

/**
 * Three `ValueField`s for a vector (position m, rotation °, scale ×) with
 * axis-coloured labels, per-axis scrub, mixed values ("—") for
 * multi-selections and display units (metric / imperial, storage metres;
 * 03 `display_units`).
 */
export function Vec3Field({
  label,
  value,
  unit,
  displayUnits = 'metric',
  step,
  onChange,
  onCommit,
  onGestureStart,
  disabled = false,
  className,
}: Vec3FieldProps): ReactNode {
  const spec = vec3Unit(unit, displayUnits);
  const s = step ?? spec.step;
  return (
    <div role="group" aria-label={label} className={cx(css.group, className)}>
      {AXES.map((axis, i) => {
        const v = value[i] ?? null;
        const index = i as 0 | 1 | 2;
        return (
          <span key={axis.name} className={css.axis}>
            <span className={cx(css.axisLabel, css.axisColor[axis.key])} aria-hidden="true">
              {axis.name}
            </span>
            <ValueField
              label={`${label} ${axis.name}`}
              className={css.field}
              value={v === null ? 0 : spec.toDisplay(v)}
              mixed={v === null}
              step={s}
              min={-VEC_LIMIT}
              max={VEC_LIMIT}
              unit={spec.suffix}
              disabled={disabled}
              onChange={(d) => {
                onChange(index, spec.fromDisplay(d));
              }}
              {...(onGestureStart === undefined ? {} : { onGestureStart })}
              onGestureEnd={(committed) => {
                if (committed) onCommit?.();
              }}
            />
          </span>
        );
      })}
    </div>
  );
}
