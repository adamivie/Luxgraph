import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useId, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { STATE_GLYPHS } from '../glyphs';
import * as list from './listbox.css';
import * as css from './tagInput.css';
import { cx, flag } from './types';
import { useAnchoredLayer } from './useAnchoredLayer';

export interface TagInputProps {
  /** Accessible name of the tag field. */
  readonly label: string;
  readonly tags: readonly string[];
  /** Existing tags offered while typing (project-wide tag set). */
  readonly suggestions: readonly string[];
  readonly onChange: (tags: readonly string[]) => void;
  readonly disabled?: boolean;
  /** DOM id of the text input (for a `<label htmlFor>` / `PropertyRow`). */
  readonly id?: string;
  readonly placeholder?: string;
  readonly className?: string;
}

/** 03 tag grammar. */
export const TAG_PATTERN = /^[a-z0-9_\-/.]+$/;
const MAX_SUGGESTIONS = 8;

/** Why `raw` cannot be added to `tags`, or null when it can. */
export function tagError(raw: string, tags: readonly string[]): string | null {
  if (raw === '') return null;
  if (!TAG_PATTERN.test(raw)) return 'Tags use lowercase letters, digits and _ - / . only';
  if (tags.includes(raw)) return `“${raw}” is already a tag`;
  return null;
}

/**
 * Tag chips with autocomplete (07 §9.3): removable chips in a shallow well and
 * an input that suggests existing tags (combobox + listbox,
 * `aria-activedescendant`). Enter, Tab (with text) or comma adds; input is
 * validated against the 03 grammar `[a-z0-9_\-/.]+` with an inline error;
 * Backspace in an empty input removes the last chip.
 */
export function TagInput({
  label,
  tags,
  suggestions,
  onChange,
  disabled = false,
  id,
  placeholder = 'Add tag…',
  className,
}: TagInputProps): ReactNode {
  const [text, setText] = useState('');
  const [active, setActive] = useState(-1);
  const [dismissed, setDismissed] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const fieldRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const layerRef = useRef<HTMLUListElement>(null);
  const baseId = useId();
  const inputId = id ?? `${baseId}-input`;
  const listId = `${baseId}-list`;
  const errorId = `${baseId}-error`;

  const query = text.trim().toLowerCase();
  const matchesList = useMemo(
    () =>
      query === ''
        ? []
        : suggestions.filter((s) => s.startsWith(query) && s !== query && !tags.includes(s)).slice(0, MAX_SUGGESTIONS),
    [suggestions, tags, query],
  );
  const open = !disabled && !dismissed && matchesList.length > 0;
  useAnchoredLayer(open, fieldRef, layerRef, {
    matchWidth: true,
    onOutside: () => {
      setDismissed(true);
    },
  });

  const add = (raw: string): boolean => {
    const tag = raw.trim().toLowerCase();
    if (tag === '') return false;
    const why = tagError(tag, tags);
    if (why !== null) {
      setError(why);
      return false;
    }
    onChange([...tags, tag]);
    setText('');
    setActive(-1);
    setError(null);
    return true;
  };

  const removeAt = (index: number): void => {
    onChange(tags.filter((_, i) => i !== index));
    inputRef.current?.focus();
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLInputElement>): void => {
    switch (e.key) {
      case 'ArrowDown':
        if (!open) {
          setDismissed(false);
          return;
        }
        e.preventDefault();
        setActive((a) => (a + 1) % matchesList.length);
        return;
      case 'ArrowUp':
        if (!open) return;
        e.preventDefault();
        setActive((a) => (a <= 0 ? matchesList.length - 1 : a - 1));
        return;
      case 'Enter': {
        e.preventDefault();
        const pick = open && active >= 0 ? matchesList[active] : undefined;
        add(pick ?? text);
        return;
      }
      case ',':
        e.preventDefault();
        add(text);
        return;
      case 'Tab':
        // Tab with text commits it and stays (a rejected tag keeps focus to show the error).
        if (text.trim() !== '' && !add(text)) e.preventDefault();
        return;
      case 'Escape':
        if (open) {
          e.preventDefault();
          e.stopPropagation();
          setDismissed(true);
        }
        return;
      case 'Backspace':
        if (text === '' && tags.length > 0) {
          e.preventDefault();
          removeAt(tags.length - 1);
        }
        return;
      default:
    }
  };

  const activeId = open && active >= 0 ? `${baseId}-opt-${String(active)}` : undefined;

  return (
    <div className={cx(css.root, className)}>
      <div
        ref={fieldRef}
        className={css.field}
        data-invalid={flag(error !== null)}
        data-disabled={flag(disabled)}
        onPointerDown={(e) => {
          if (e.target === e.currentTarget) {
            e.preventDefault();
            inputRef.current?.focus();
          }
        }}
      >
        <ul role="list" className={css.chips} aria-label={`${label}: current tags`}>
          {tags.map((tag, i) => (
            <li key={tag} className={css.chip}>
              {tag}
              {!disabled && (
                <button
                  type="button"
                  className={css.remove}
                  aria-label={`Remove tag ${tag}`}
                  onClick={() => {
                    removeAt(i);
                  }}
                >
                  ✕
                </button>
              )}
            </li>
          ))}
        </ul>
        <input
          ref={inputRef}
          id={inputId}
          className={css.input}
          role="combobox"
          aria-label={label}
          aria-autocomplete="list"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          aria-activedescendant={activeId}
          aria-invalid={error !== null || undefined}
          aria-describedby={error === null ? undefined : errorId}
          disabled={disabled}
          placeholder={tags.length === 0 ? placeholder : ''}
          autoComplete="off"
          spellCheck={false}
          value={text}
          onChange={(e) => {
            setText(e.currentTarget.value);
            setActive(-1);
            setDismissed(false);
            setError(null);
          }}
          onKeyDown={onKeyDown}
          onBlur={() => {
            setDismissed(true);
          }}
        />
      </div>
      {error !== null && (
        <p id={errorId} className={css.error} role="alert">
          <span aria-hidden="true">{STATE_GLYPHS.error} </span>
          {error}
        </p>
      )}
      {open &&
        createPortal(
          <ul
            ref={layerRef}
            id={listId}
            role="listbox"
            aria-label={`${label} suggestions`}
            className={css.suggestions}
            style={{ visibility: 'hidden', left: 0, top: 0 }}
            data-elevation="floating"
          >
            {matchesList.map((s, i) => (
              <li
                key={s}
                id={`${baseId}-opt-${String(i)}`}
                role="option"
                aria-selected={i === active}
                className={list.option}
                data-active={i === active ? '' : undefined}
                onPointerDown={(e) => {
                  e.preventDefault();
                }}
                onClick={() => {
                  add(s);
                }}
              >
                <span className={list.optionLabel}>{s}</span>
              </li>
            ))}
          </ul>,
          document.body,
        )}
    </div>
  );
}
