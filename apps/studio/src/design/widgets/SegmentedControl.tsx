import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useMemo, useRef } from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as css from './segmented.css';
import { Tooltip } from './Tooltip';
import { cx, type DemoState, flag } from './types';

export interface SegmentedOption<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Optional glyph shown before the label (icon-only when `iconOnly`). */
  readonly glyph?: string;
  readonly disabled?: boolean;
  /** Shortcut shown in the tooltip (`V`, `Ctrl+1`). */
  readonly shortcut?: string;
  /** Forced visual state for the design page. */
  readonly demoState?: DemoState;
}

export interface SegmentedControlProps<T extends string> {
  /** Accessible name of the radio group. */
  readonly label: string;
  readonly options: readonly SegmentedOption<T>[];
  readonly value: T;
  readonly onChange: (value: T) => void;
  readonly size?: 'sm' | 'md';
  /** Segments show only their glyph; the label becomes the accessible name and tooltip. */
  readonly iconOnly?: boolean;
  /** Underline colour of the selected segment. Default `accent.ui`. */
  readonly color?: string;
  readonly className?: string;
}

/**
 * Segmented control (07 §7.3 Button/Toggle "full-width 2 px underline for
 * segmented controls"): a WAI-ARIA radio group of segments in one inset well;
 * the selected segment is raised and carries the luminous underline chip.
 * Roving tabindex; arrows move and select (wrapping, disabled skipped),
 * Home/End jump. Used for view, tool and colour-mode switches.
 */
export function SegmentedControl<T extends string>({
  label,
  options,
  value,
  onChange,
  size = 'md',
  iconOnly = false,
  color = tokens.color.accent.ui,
  className,
}: SegmentedControlProps<T>): ReactNode {
  const refs = useRef(new Map<T, HTMLButtonElement>());
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  const enabled = options.filter((o) => o.disabled !== true);
  const focusable = enabled.some((o) => o.value === value) ? value : enabled[0]?.value;

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (enabled.length === 0) return;
    const index = enabled.findIndex((o) => o.value === value);
    let next: SegmentedOption<T> | undefined;
    switch (e.key) {
      case 'ArrowRight':
      case 'ArrowDown':
        next = enabled[(index + 1) % enabled.length];
        break;
      case 'ArrowLeft':
      case 'ArrowUp':
        next = enabled[(index - 1 + enabled.length) % enabled.length];
        break;
      case 'Home':
        next = enabled[0];
        break;
      case 'End':
        next = enabled[enabled.length - 1];
        break;
      default:
        return;
    }
    if (next === undefined) return;
    e.preventDefault();
    if (next.value !== value) onChange(next.value);
    refs.current.get(next.value)?.focus();
  };

  return (
    <div
      role="radiogroup"
      aria-label={label}
      className={cx(css.group, css.size[size], className)}
      style={glowInlineStyle(glow)}
      onKeyDown={onKeyDown}
    >
      {options.map((o) => {
        const checked = o.value === value;
        const disabled = o.disabled === true;
        const showGlyph = o.glyph !== undefined;
        const button = (
          <button
            key={o.value}
            ref={(el) => {
              if (el === null) refs.current.delete(o.value);
              else refs.current.set(o.value, el);
            }}
            type="button"
            role="radio"
            aria-checked={checked}
            aria-disabled={disabled || undefined}
            aria-label={iconOnly ? o.label : undefined}
            tabIndex={o.value === focusable ? 0 : -1}
            className={css.segment}
            data-icon-only={flag(iconOnly && showGlyph)}
            data-demo-state={o.demoState}
            data-value={o.value}
            onClick={() => {
              if (!disabled && !checked) onChange(o.value);
            }}
          >
            {showGlyph && (
              <span className={css.glyph} aria-hidden="true">
                {o.glyph}
              </span>
            )}
            {!(iconOnly && showGlyph) && o.label}
            {checked && <span className={css.indicator} aria-hidden="true" />}
          </button>
        );
        // Icon-only segments and segments with a shortcut explain themselves in a tooltip.
        return iconOnly || o.shortcut !== undefined ? (
          <Tooltip key={o.value} content={o.label} {...(o.shortcut === undefined ? {} : { shortcut: o.shortcut })}>
            {button}
          </Tooltip>
        ) : (
          button
        );
      })}
    </div>
  );
}
