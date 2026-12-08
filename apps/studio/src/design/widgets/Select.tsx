import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';

import * as css from './listbox.css';
import { type DemoState, cx } from './types';
import { useAnchoredLayer } from './useAnchoredLayer';

export interface SelectOption<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Secondary text at the right of the option (units, slugs, counts). */
  readonly detail?: string;
  readonly disabled?: boolean;
}

export interface SelectProps<T extends string> {
  /** Accessible name. */
  readonly label: string;
  readonly options: readonly SelectOption<T>[];
  readonly value: T | null;
  readonly onChange: (value: T) => void;
  /** Filter as you type (on for > 12 options by default). */
  readonly searchable?: boolean;
  readonly placeholder?: string;
  readonly disabled?: boolean;
  /** Mixed value of a multi-selection (shown as "—", 07 §6.3). */
  readonly mixed?: boolean;
  /** DOM id of the trigger (for a `<label htmlFor>` / `PropertyRow`). */
  readonly id?: string;
  readonly demoState?: DemoState;
  readonly className?: string;
}

/** Options above which the list filters as you type by default. */
const SEARCH_THRESHOLD = 12;
/** Type-ahead buffer reset (WAI-ARIA listbox pattern). */
const TYPEAHEAD_MS = 500;
const PAGE = 8;

function matches(option: SelectOption<string>, query: string): boolean {
  if (query === '') return true;
  const q = query.toLowerCase();
  return option.label.toLowerCase().includes(q) || (option.detail?.toLowerCase().includes(q) ?? false);
}

/**
 * Select / combobox (07 §7.3 family): a raised trigger that opens a floating
 * glass listbox. WAI-ARIA combobox pattern with `aria-activedescendant`
 * (focus stays on the trigger, or on the filter input for searchable lists):
 * arrows / Home / End / PageUp / PageDown move, Enter / Space choose, type-ahead
 * jumps, Escape closes without changing the value. Long lists (IC slugs,
 * colour orders, blend modes) filter as you type.
 */
export function Select<T extends string>({
  label,
  options,
  value,
  onChange,
  searchable,
  placeholder = 'Choose…',
  disabled = false,
  mixed = false,
  id,
  demoState,
  className,
}: SelectProps<T>): ReactNode {
  const filterable = searchable ?? options.length > SEARCH_THRESHOLD;
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [activeRaw, setActive] = useState(-1);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const layerRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const typeahead = useRef<{ text: string; at: number }>({ text: '', at: 0 });
  const baseId = useId();
  const listId = `${baseId}-list`;
  const optionId = (i: number): string => `${baseId}-opt-${String(i)}`;

  const visible = useMemo(
    () => options.filter((o) => matches(o, filterable ? query : '')),
    [options, query, filterable],
  );
  const selected = options.find((o) => o.value === value) ?? null;
  // Filtering can invalidate the active option: fall back to the first enabled one.
  const active =
    activeRaw >= 0 && activeRaw < visible.length && visible[activeRaw]?.disabled !== true
      ? activeRaw
      : firstEnabled(visible, 0, 1);

  const close = (refocus: boolean): void => {
    setOpen(false);
    setQuery('');
    if (refocus) triggerRef.current?.focus({ preventScroll: true });
  };

  useAnchoredLayer(open, triggerRef, layerRef, {
    matchWidth: true,
    onOutside: () => {
      close(false);
    },
  });

  const openList = (at?: number): void => {
    if (disabled) return;
    const start =
      at ??
      Math.max(
        0,
        visible.findIndex((o) => o.value === value),
      );
    setActive(firstEnabled(visible, start, 1));
    setOpen(true);
  };

  const choose = (index: number): void => {
    const o = visible[index];
    if (o === undefined || o.disabled === true) return;
    close(true);
    if (o.value !== value || mixed) onChange(o.value);
  };

  // Keep the active option in view.
  useLayoutEffect(() => {
    if (!open || active < 0) return;
    const el = listRef.current?.querySelector<HTMLElement>('[data-active]');
    if (el !== null && el !== undefined && typeof el.scrollIntoView === 'function')
      el.scrollIntoView({ block: 'nearest' });
  }, [open, active]);

  const move = (delta: number): void => {
    if (visible.length === 0) return;
    const dir = delta > 0 ? 1 : -1;
    const target = Math.min(visible.length - 1, Math.max(0, (active < 0 ? 0 : active) + delta));
    setActive(firstEnabled(visible, target, dir));
  };

  const jumpTypeahead = (ch: string, now: number): void => {
    const t = typeahead.current;
    t.text = now - t.at > TYPEAHEAD_MS ? ch : t.text + ch;
    t.at = now;
    // Repeating one character cycles through the options starting with it (WAI-ARIA listbox).
    if (t.text === ch.repeat(t.text.length)) t.text = ch;
    const q = t.text.toLowerCase();
    const from = active < 0 ? 0 : active;
    const order = [...visible.keys()].map((k) => (from + (t.text.length === 1 ? 1 : 0) + k) % visible.length);
    const hit = order.find((i) => visible[i]?.disabled !== true && visible[i]?.label.toLowerCase().startsWith(q));
    if (hit === undefined) return;
    if (!open) openList(hit);
    else setActive(hit);
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLElement>, fromSearch: boolean): void => {
    if (disabled) return;
    if (!open) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        openList();
      } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey && !filterable) {
        e.preventDefault();
        jumpTypeahead(e.key, e.timeStamp);
      }
      return;
    }
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        if (e.altKey) return;
        move(1);
        return;
      case 'ArrowUp':
        e.preventDefault();
        if (e.altKey) {
          choose(active);
          return;
        }
        move(-1);
        return;
      case 'PageDown':
        e.preventDefault();
        move(PAGE);
        return;
      case 'PageUp':
        e.preventDefault();
        move(-PAGE);
        return;
      case 'Home':
        if (fromSearch) return;
        e.preventDefault();
        setActive(firstEnabled(visible, 0, 1));
        return;
      case 'End':
        if (fromSearch) return;
        e.preventDefault();
        setActive(firstEnabled(visible, visible.length - 1, -1));
        return;
      case 'Enter':
        e.preventDefault();
        choose(active);
        return;
      case ' ':
        if (fromSearch) return;
        e.preventDefault();
        choose(active);
        return;
      case 'Escape':
        e.preventDefault();
        e.stopPropagation();
        close(true);
        return;
      case 'Tab':
        close(false);
        return;
      default:
        if (!fromSearch && e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          jumpTypeahead(e.key, e.timeStamp);
        }
    }
  };

  const shown = mixed ? '—' : (selected?.label ?? placeholder);
  const activeId = open && active >= 0 && active < visible.length ? optionId(active) : undefined;

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        role="combobox"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-activedescendant={filterable ? undefined : activeId}
        disabled={disabled}
        className={cx(css.trigger, className)}
        data-demo-state={demoState}
        data-mixed={mixed || undefined}
        onClick={() => {
          if (open) close(true);
          else openList();
        }}
        onKeyDown={(e) => {
          onKeyDown(e, false);
        }}
      >
        <span className={css.triggerText} data-placeholder={selected === null && !mixed ? '' : undefined}>
          {shown}
        </span>
        <span className={css.chevron} aria-hidden="true">
          ▾
        </span>
      </button>
      {open &&
        createPortal(
          <div
            ref={layerRef}
            className={css.layer}
            style={{ visibility: 'hidden', left: 0, top: 0 }}
            data-elevation="floating"
          >
            {filterable && (
              <input
                className={css.search}
                role="combobox"
                aria-label={`Filter ${label}`}
                aria-autocomplete="list"
                aria-expanded="true"
                aria-controls={listId}
                aria-activedescendant={activeId}
                placeholder="Type to filter"
                // Opening a searchable list is a deliberate request to type.
                autoFocus
                value={query}
                onChange={(e) => {
                  setQuery(e.currentTarget.value);
                }}
                onKeyDown={(e) => {
                  onKeyDown(e, true);
                }}
              />
            )}
            <ul ref={listRef} id={listId} role="listbox" aria-label={label} className={css.list}>
              {visible.map((o, i) => {
                const isSelected = !mixed && o.value === value;
                return (
                  <li
                    key={o.value}
                    id={optionId(i)}
                    role="option"
                    aria-selected={isSelected}
                    aria-disabled={o.disabled === true || undefined}
                    className={css.option}
                    data-active={i === active ? '' : undefined}
                    onPointerDown={(e) => {
                      // Keep focus on the trigger / filter input.
                      e.preventDefault();
                    }}
                    onPointerMove={() => {
                      if (o.disabled !== true && i !== active) setActive(i);
                    }}
                    onClick={() => {
                      choose(i);
                    }}
                  >
                    <span className={css.check} aria-hidden="true">
                      {isSelected ? '✓' : ''}
                    </span>
                    <span className={css.optionLabel}>{o.label}</span>
                    {o.detail !== undefined && <span className={css.optionDetail}>{o.detail}</span>}
                  </li>
                );
              })}
            </ul>
            {visible.length === 0 && <p className={css.empty}>No matches for “{query}”</p>}
          </div>,
          document.body,
        )}
    </>
  );
}

/** First enabled option from `start` walking in `dir`, else the nearest one the other way, else −1. */
function firstEnabled(list: readonly SelectOption<string>[], start: number, dir: 1 | -1): number {
  for (let i = start; i >= 0 && i < list.length; i += dir) if (list[i]?.disabled !== true) return i;
  for (let i = start - dir; i >= 0 && i < list.length; i -= dir) if (list[i]?.disabled !== true) return i;
  return -1;
}
