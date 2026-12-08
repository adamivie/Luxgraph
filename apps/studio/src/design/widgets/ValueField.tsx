import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';

import { tokens } from '../tokens';
import { baseIncrement, type ValueRange } from './valueRange';
import { cx, type DemoState, flag } from './types';
import { useSliderInput } from './useSliderInput';
import * as css from './valueField.css';
import { displayDecimals, formatValue, parseValueInput } from './valueFormat';

export interface ValueFieldProps {
  /** Accessible name. */
  readonly label: string;
  readonly value: number;
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  /** Unit shown after the number and accepted when typed (`%`, `ms`, `Hz`, `dB`, `°`, `BPM`…). */
  readonly unit?: string;
  /** Fixed decimals; default from the step. */
  readonly decimals?: number;
  readonly onChange: (value: number) => void;
  readonly onGestureStart?: () => void;
  readonly onGestureEnd?: (committed: boolean) => void;
  readonly disabled?: boolean;
  /**
   * Mixed value of a multi-selection (07 §6.3): shows "—", announces "mixed";
   * scrub and steps are off (there is no common start value), typing sets all.
   */
  readonly mixed?: boolean;
  readonly demoState?: DemoState;
  readonly className?: string;
}

/** How long the invalid state (outline + shake) stays visible. */
const INVALID_MS = 600;

/**
 * Numeric field (07 §7.3): monospace tabular digits in a shallow well; drag
 * horizontally to scrub (Shift = fine), arrow keys ± step, double-click or
 * Enter to type a value with optional unit, Escape to cancel; invalid input
 * shakes (120 ms) and reverts. ARIA spinbutton.
 */
export function ValueField({
  label,
  value,
  min = Number.MIN_SAFE_INTEGER,
  max = Number.MAX_SAFE_INTEGER,
  step = 1,
  unit,
  decimals,
  onChange,
  onGestureStart,
  onGestureEnd,
  disabled = false,
  mixed = false,
  demoState,
  className,
}: ValueFieldProps) {
  const range: ValueRange = useMemo(() => ({ min, max, step }), [min, max, step]);
  const places = displayDecimals(range, decimals);
  const text = mixed ? '—' : formatValue(value, places);
  const [editing, setEditing] = useState<string | null>(null);
  const [invalid, setInvalid] = useState(false);
  const invalidTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const inputId = useId();

  const finite = Number.isFinite(max - min) && max - min < Number.MAX_SAFE_INTEGER;
  const { dragging, handlers, wheelRef } = useSliderInput({
    value,
    range,
    onChange,
    onGestureStart,
    onGestureEnd,
    axis: 'horizontal',
    pxPerRange: finite ? ((max - min) / baseIncrement(range)) * tokens.interaction.scrubPxPerStep : 1,
    disabled: disabled || mixed || editing !== null || !finite,
  });

  const flagInvalid = (): void => {
    setInvalid(false);
    // Restart the shake if it is already showing.
    requestAnimationFrame(() => {
      setInvalid(true);
    });
    if (invalidTimer.current !== null) clearTimeout(invalidTimer.current);
    invalidTimer.current = setTimeout(() => {
      setInvalid(false);
    }, INVALID_MS);
  };

  const rootRef = useRef<HTMLSpanElement | null>(null);
  const setRoot = useCallback(
    (el: HTMLSpanElement | null) => {
      rootRef.current = el;
      wheelRef(el);
    },
    [wheelRef],
  );
  /** Set when an edit session ends, so the field gets focus back after the input unmounts. */
  const refocus = useRef(false);
  useEffect(() => {
    if (editing === null && refocus.current) {
      refocus.current = false;
      rootRef.current?.focus();
    }
  }, [editing]);
  useEffect(
    () => () => {
      if (invalidTimer.current !== null) clearTimeout(invalidTimer.current);
    },
    [],
  );

  const endEditing = (): void => {
    refocus.current = true;
    setEditing(null);
  };

  const applyTyped = (raw: string): void => {
    const parsed = parseValueInput(raw, { unit, range });
    if (parsed === null) {
      flagInvalid();
      return;
    }
    if (parsed !== value || mixed) {
      onGestureStart?.();
      onChange(parsed);
      onGestureEnd?.(true);
    }
  };

  const commit = (raw: string): void => {
    endEditing();
    applyTyped(raw);
  };

  const startEditing = (): void => {
    if (!disabled) setEditing(mixed ? '' : text);
  };

  const valueText = mixed ? 'mixed' : unit === undefined ? text : `${text} ${unit}`;

  return (
    <span
      ref={setRoot}
      role="spinbutton"
      tabIndex={disabled || editing !== null ? -1 : 0}
      aria-label={label}
      aria-valuenow={mixed ? undefined : value}
      aria-valuetext={valueText}
      {...(Number.isFinite(min) && min > Number.MIN_SAFE_INTEGER ? { 'aria-valuemin': min } : {})}
      {...(Number.isFinite(max) && max < Number.MAX_SAFE_INTEGER ? { 'aria-valuemax': max } : {})}
      aria-disabled={disabled || undefined}
      aria-invalid={invalid || undefined}
      className={cx(css.field, className)}
      data-dragging={flag(dragging)}
      data-editing={flag(editing !== null)}
      data-invalid={flag(invalid)}
      data-disabled={flag(disabled)}
      data-mixed={flag(mixed)}
      data-demo-state={demoState}
      {...handlers}
      onKeyDown={(e) => {
        if (editing !== null) return;
        if (e.key === 'Enter' && !disabled) {
          e.preventDefault();
          startEditing();
          return;
        }
        handlers.onKeyDown(e);
      }}
      onDoubleClick={startEditing}
    >
      {editing === null ? (
        <>
          <span className={css.number}>{text}</span>
          {unit !== undefined && !mixed && <span className={css.unit}>{unit}</span>}
        </>
      ) : (
        <input
          id={inputId}
          className={css.input}
          aria-label={`${label} value`}
          inputMode="decimal"
          // Typing mode is entered deliberately (double-click / Enter): focus the input.
          autoFocus
          value={editing}
          onFocus={(e) => {
            e.currentTarget.select();
          }}
          onChange={(e) => {
            setEditing(e.currentTarget.value);
          }}
          onPointerDown={(e) => {
            e.stopPropagation();
          }}
          onKeyDown={(e) => {
            e.stopPropagation();
            if (e.key === 'Enter') {
              e.preventDefault();
              commit(e.currentTarget.value);
            } else if (e.key === 'Escape') {
              e.preventDefault();
              endEditing();
            }
          }}
          onBlur={(e) => {
            // Blur by clicking elsewhere commits; focus stays where the operator clicked.
            if (refocus.current) return;
            const raw = e.currentTarget.value;
            setEditing(null);
            applyTyped(raw);
          }}
        />
      )}
    </span>
  );
}
