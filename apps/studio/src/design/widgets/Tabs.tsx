import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useMemo, useRef } from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as css from './tabs.css';
import { cx, type DemoState } from './types';

export interface TabItem<Id extends string> {
  readonly id: Id;
  readonly label: ReactNode;
  readonly glyph?: string;
  readonly disabled?: boolean;
  /** Why the tab is disabled: tooltip and accessible description. */
  readonly reason?: string;
  /** Forced visual state for the design page. */
  readonly demoState?: DemoState;
}

export interface TabsProps<Id extends string> {
  /** Accessible name of the tab list. */
  readonly label: string;
  readonly items: readonly TabItem<Id>[];
  readonly value: Id;
  readonly onChange: (id: Id) => void;
  /** DOM id of each tab (for `aria-labelledby` on panels). Default `${idPrefix}-tab-${id}`. */
  readonly idPrefix: string;
  /** DOM id of the panel each tab controls; omit when the tabs drive something that is not a tabpanel. */
  readonly panelId?: (id: Id) => string;
  /** Underline colour of the selected tab. Default `accent.ui`. */
  readonly color?: string;
  readonly className?: string;
}

/**
 * Tab list (WAI-ARIA tabs, automatic activation): roving tabindex, Left/Right
 * (wrapping), Home/End; disabled tabs are skipped. Inset well track, raised
 * selected tab with a luminous underline (prototype workspace nav, 07 §7.3).
 */
export function Tabs<Id extends string>({
  label,
  items,
  value,
  onChange,
  idPrefix,
  panelId,
  color = tokens.color.accent.ui,
  className,
}: TabsProps<Id>) {
  const refs = useRef(new Map<Id, HTMLButtonElement>());
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  const enabled = items.filter((i) => i.disabled !== true);
  // Roving tabindex: the selected tab, or the first enabled one when nothing valid is selected.
  const focusable = enabled.some((i) => i.id === value) ? value : enabled[0]?.id;

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (enabled.length === 0) return;
    const index = enabled.findIndex((i) => i.id === value);
    let next: TabItem<Id> | undefined;
    switch (e.key) {
      case 'ArrowRight':
        next = enabled[(index + 1) % enabled.length];
        break;
      case 'ArrowLeft':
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
    onChange(next.id);
    refs.current.get(next.id)?.focus();
  };

  return (
    <div
      role="tablist"
      aria-label={label}
      className={cx(css.list, className)}
      style={glowInlineStyle(glow)}
      onKeyDown={onKeyDown}
    >
      {items.map((item) => {
        const selected = item.id === value;
        const disabled = item.disabled === true;
        return (
          <button
            key={item.id}
            ref={(el) => {
              if (el === null) refs.current.delete(item.id);
              else refs.current.set(item.id, el);
            }}
            type="button"
            role="tab"
            id={`${idPrefix}-tab-${item.id}`}
            aria-selected={selected}
            aria-controls={panelId?.(item.id)}
            aria-disabled={disabled || undefined}
            title={disabled ? item.reason : undefined}
            aria-description={disabled ? item.reason : undefined}
            tabIndex={item.id === focusable ? 0 : -1}
            className={css.tab}
            data-demo-state={item.demoState}
            onClick={() => {
              if (!disabled && !selected) onChange(item.id);
            }}
          >
            {item.glyph !== undefined && (
              <span className={css.glyph} aria-hidden="true">
                {item.glyph}
              </span>
            )}
            {item.label}
            {selected && <span className={css.indicator} aria-hidden="true" />}
          </button>
        );
      })}
    </div>
  );
}
