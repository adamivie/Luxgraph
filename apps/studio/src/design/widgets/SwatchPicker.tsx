import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';

import { GlassPopover } from '../glass/GlassPopover';
import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as list from './listbox.css';
import * as css from './swatch.css';
import { cx, type DemoState, flag } from './types';

export interface SwatchPickerProps {
  /** Accessible name ("Track colour", "Test colour"). */
  readonly label: string;
  /** `#rrggbb`. */
  readonly value: string;
  readonly onChange: (color: string) => void;
  /** Swatches offered; default the 24 `color.content` swatches. */
  readonly swatches?: readonly string[];
  /** Offer black (off) as a hollow-ring swatch after the palette. */
  readonly includeBlack?: boolean;
  readonly disabled?: boolean;
  /** DOM id of the trigger (for a `<label htmlFor>`). */
  readonly id?: string;
  readonly demoState?: DemoState;
  readonly className?: string;
}

const COLUMNS = 8;
const BLACK = tokens.color.safety.blackout;

const same = (a: string, b: string): boolean => a.toLowerCase() === b.toLowerCase();

/**
 * Content colour picker (07 §7.1 `color.content`): a raised trigger with the
 * current colour chip opens a floating grid of glowing swatches (radio group
 * with 2-D arrow navigation, Home/End; Enter / Space / click choose and close;
 * Escape closes unchanged). Black is a hollow ring so it never disappears
 * (07 §7.3); the chosen swatch carries a check mark, not only colour.
 */
export function SwatchPicker({
  label,
  value,
  onChange,
  swatches = tokens.color.content,
  includeBlack = false,
  disabled = false,
  id,
  demoState,
  className,
}: SwatchPickerProps): ReactNode {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const all = useMemo(() => (includeBlack ? [...swatches, BLACK] : [...swatches]), [swatches, includeBlack]);
  const chosen = all.findIndex((c) => same(c, value));
  const [focusIndex, setFocusIndex] = useState(0);
  const current = glowFromCss(value, tokens.glow.level.active);

  // Opening focuses the roving swatch (after GlassPopover's own focus-in, which runs first).
  useEffect(() => {
    if (open) refs.current[focusIndex]?.focus({ preventScroll: true });
  }, [open, focusIndex]);

  const choose = (color: string): void => {
    setOpen(false);
    if (!same(color, value)) onChange(color);
  };

  const onGridKey = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    const n = all.length;
    let next: number;
    switch (e.key) {
      case 'ArrowRight':
        next = (focusIndex + 1) % n;
        break;
      case 'ArrowLeft':
        next = (focusIndex - 1 + n) % n;
        break;
      case 'ArrowDown':
        next = focusIndex + COLUMNS < n ? focusIndex + COLUMNS : focusIndex % COLUMNS;
        break;
      case 'ArrowUp': {
        if (focusIndex - COLUMNS >= 0) next = focusIndex - COLUMNS;
        else {
          const col = focusIndex % COLUMNS;
          const lastRow = Math.floor((n - 1) / COLUMNS) * COLUMNS;
          next = Math.min(n - 1, lastRow + col);
        }
        break;
      }
      case 'Home':
        next = 0;
        break;
      case 'End':
        next = n - 1;
        break;
      default:
        return;
    }
    e.preventDefault();
    setFocusIndex(next);
    refs.current[next]?.focus();
  };

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        className={cx(list.trigger, className)}
        aria-label={`${label}: ${value.toUpperCase()}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        disabled={disabled}
        data-demo-state={demoState}
        onClick={() => {
          if (!open) setFocusIndex(chosen >= 0 ? chosen : 0);
          setOpen(!open);
        }}
      >
        <span
          className={css.triggerChip}
          style={glowInlineStyle(current)}
          data-black={flag(current.hollow)}
          aria-hidden="true"
        />
        <span className={cx(list.triggerText, css.hex)}>{value.toUpperCase()}</span>
        <span className={list.chevron} aria-hidden="true">
          ▾
        </span>
      </button>
      <GlassPopover
        open={open}
        onClose={() => {
          setOpen(false);
        }}
        anchorRef={triggerRef}
        label={label}
      >
        <div role="radiogroup" aria-label={label} className={css.grid} onKeyDown={onGridKey}>
          {all.map((c, i) => {
            const state = glowFromCss(c, i === chosen ? tokens.glow.level.playing : tokens.glow.level.active);
            const isChosen = i === chosen;
            return (
              <button
                key={c}
                ref={(el) => {
                  refs.current[i] = el;
                }}
                type="button"
                role="radio"
                aria-checked={isChosen}
                aria-label={same(c, BLACK) ? 'Black (off)' : `Swatch ${String(i + 1)} ${c.toUpperCase()}`}
                tabIndex={i === focusIndex ? 0 : -1}
                className={css.swatch}
                style={glowInlineStyle(state)}
                data-black={flag(state.hollow)}
                onClick={() => {
                  choose(c);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault();
                    choose(c);
                  }
                }}
              >
                {isChosen && (
                  <>
                    <span className={css.ring} aria-hidden="true" />
                    <span className={css.mark} aria-hidden="true">
                      ✓
                    </span>
                  </>
                )}
              </button>
            );
          })}
        </div>
      </GlassPopover>
    </>
  );
}
