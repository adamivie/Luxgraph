/**
 * Inspector rows for the stage editors: labelled numeric fields whose drags
 * stream as one gesture (one undo entry per scrub), text fields that commit
 * on Enter/blur, native selects, checkboxes and a tag editor. Thin wrappers
 * over the design system's `ValueField` and locally styled native inputs.
 *
 * Owner: stage agent.
 */

import { type ReactNode, useId, useRef, useState } from 'react';

import { ValueField } from '@/design';
import { useServices } from '@/shell';

import * as css from './stage.css';
import { beginGesture, type StageGesture } from './stageEdits';

export function Section({ title, children }: { readonly title: string; readonly children: ReactNode }) {
  const id = useId();
  return (
    <section className={css.section} aria-labelledby={id}>
      <h3 id={id} className={css.sectionTitle}>
        {title}
      </h3>
      {children}
    </section>
  );
}

export function Row({
  label,
  htmlFor,
  children,
}: {
  readonly label: string;
  readonly htmlFor?: string;
  readonly children: ReactNode;
}) {
  return (
    <div className={css.field}>
      {htmlFor === undefined ? <span>{label}</span> : <label htmlFor={htmlFor}>{label}</label>}
      <div className={css.fieldControls}>{children}</div>
    </div>
  );
}

/**
 * Gesture plumbing for a numeric field: a drag opens `gesture.begin`, each
 * change is sent in the gesture's group, the end commits one undo entry (a
 * cancelled drag re-sends the start value, then commits nothing new).
 */
export function useGestureEdit(
  send: (value: number, gesture: StageGesture | null) => void,
  start: number,
): {
  readonly onGestureStart: () => void;
  readonly onChange: (v: number) => void;
  readonly onGestureEnd: (committed: boolean) => void;
} {
  const services = useServices();
  const g = useRef<{ gesture: StageGesture | null; start: number } | null>(null);
  return {
    onGestureStart: () => {
      g.current = { gesture: beginGesture(services), start };
    },
    onChange: (v) => {
      send(v, g.current?.gesture ?? null);
    },
    onGestureEnd: (committed) => {
      const cur = g.current;
      g.current = null;
      if (cur === null) return;
      if (!committed) send(cur.start, cur.gesture);
      void cur.gesture?.end(true);
    },
  };
}

export interface NumberRowProps {
  readonly label: string;
  readonly value: number;
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly unit?: string;
  readonly decimals?: number;
  readonly disabled?: boolean;
  /** Sends the value (inside the gesture's group while dragging). */
  readonly send: (value: number, gesture: StageGesture | null) => void;
}

export function NumberRow({ label, value, send, ...rest }: NumberRowProps) {
  const edit = useGestureEdit(send, value);
  return (
    <Row label={label}>
      <ValueField label={label} value={value} {...rest} {...edit} />
    </Row>
  );
}

/** Three numeric fields (x, y, z) in one row. */
export function Vec3Row({
  label,
  value,
  step = 0.01,
  unit,
  decimals,
  disabled,
  send,
}: {
  readonly label: string;
  readonly value: readonly [number, number, number];
  readonly step?: number;
  readonly unit?: string;
  readonly decimals?: number;
  readonly disabled?: boolean;
  readonly send: (value: [number, number, number], gesture: StageGesture | null) => void;
}) {
  const axes = ['X', 'Y', 'Z'] as const;
  return (
    <div className={css.fieldStacked} role="group" aria-label={label}>
      <span>{label}</span>
      <div className={css.vec3}>
        {axes.map((a, k) => (
          <AxisField
            key={a}
            label={`${label} ${a}`}
            value={value[k] ?? 0}
            step={step}
            {...(unit === undefined ? {} : { unit })}
            {...(decimals === undefined ? {} : { decimals })}
            disabled={disabled === true}
            send={(v, gesture) => {
              const next: [number, number, number] = [value[0], value[1], value[2]];
              next[k] = v;
              send(next, gesture);
            }}
          />
        ))}
      </div>
    </div>
  );
}

function AxisField({
  label,
  value,
  send,
  ...rest
}: {
  readonly label: string;
  readonly value: number;
  readonly step: number;
  readonly unit?: string;
  readonly decimals?: number;
  readonly disabled: boolean;
  readonly send: (v: number, gesture: StageGesture | null) => void;
}) {
  const edit = useGestureEdit(send, value);
  // A finite range enables scrubbing and arrow keys (ValueField needs one).
  return (
    <ValueField className={css.axisField} label={label} value={value} min={-10_000} max={10_000} {...rest} {...edit} />
  );
}

export function TextRow({
  label,
  value,
  onCommit,
  multiline = false,
  disabled = false,
  placeholder,
}: {
  readonly label: string;
  readonly value: string;
  readonly onCommit: (v: string) => void;
  readonly multiline?: boolean;
  readonly disabled?: boolean;
  readonly placeholder?: string;
}) {
  const id = useId();
  return (
    <Row label={label} htmlFor={id}>
      <CommitInput
        id={id}
        value={value}
        onCommit={onCommit}
        multiline={multiline}
        disabled={disabled}
        {...(placeholder === undefined ? {} : { placeholder })}
      />
    </Row>
  );
}

/** A text input that commits on Enter / blur and reverts on Escape. */
export function CommitInput({
  id,
  value,
  onCommit,
  multiline = false,
  disabled = false,
  placeholder,
  label,
  className,
}: {
  readonly id?: string;
  readonly value: string;
  readonly onCommit: (v: string) => void;
  readonly multiline?: boolean;
  readonly disabled?: boolean;
  readonly placeholder?: string;
  readonly label?: string;
  readonly className?: string;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const text = draft ?? value;
  const commit = (): void => {
    if (draft !== null && draft !== value) onCommit(draft);
    setDraft(null);
  };
  const common = {
    id,
    value: text,
    disabled,
    placeholder,
    'aria-label': label,
    onChange: (e: { currentTarget: { value: string } }) => {
      setDraft(e.currentTarget.value);
    },
    onBlur: commit,
  };
  return multiline ? (
    <textarea
      {...common}
      className={className ?? css.textarea}
      onKeyDown={(e) => {
        if (e.key === 'Escape') setDraft(null);
        else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) commit();
      }}
    />
  ) : (
    <input
      {...common}
      className={className ?? css.input}
      onKeyDown={(e) => {
        if (e.key === 'Enter') commit();
        else if (e.key === 'Escape') setDraft(null);
      }}
    />
  );
}

export function SelectRow<T extends string>({
  label,
  value,
  options,
  onChange,
  disabled = false,
}: {
  readonly label: string;
  readonly value: T;
  readonly options: readonly (T | { readonly value: T; readonly label: string })[];
  readonly onChange: (v: T) => void;
  readonly disabled?: boolean;
}) {
  const id = useId();
  return (
    <Row label={label} htmlFor={id}>
      <select
        id={id}
        className={css.select}
        value={value}
        disabled={disabled}
        onChange={(e) => {
          const v = e.currentTarget.value;
          const hit = options.find((o) => (typeof o === 'string' ? o : o.value) === v);
          if (hit !== undefined) onChange(typeof hit === 'string' ? hit : hit.value);
        }}
      >
        {options.map((o) => {
          const v = typeof o === 'string' ? o : o.value;
          return (
            <option key={v} value={v}>
              {typeof o === 'string' ? splitCamel(o) : o.label}
            </option>
          );
        })}
      </select>
    </Row>
  );
}

/** `BottomLeft` → `Bottom left`. */
export function splitCamel(s: string): string {
  const t = s.replace(/_/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2');
  return t.charAt(0).toUpperCase() + t.slice(1).toLowerCase();
}

export function CheckRow({
  label,
  checked,
  onChange,
  disabled = false,
  mixed = false,
}: {
  readonly label: string;
  readonly checked: boolean;
  readonly onChange: (v: boolean) => void;
  readonly disabled?: boolean;
  readonly mixed?: boolean;
}) {
  const id = useId();
  return (
    <Row label={label} htmlFor={id}>
      <input
        id={id}
        type="checkbox"
        className={css.checkbox}
        checked={checked}
        disabled={disabled}
        ref={(el) => {
          if (el !== null) el.indeterminate = mixed;
        }}
        onChange={(e) => {
          onChange(e.currentTarget.checked);
        }}
      />
    </Row>
  );
}

export function TagsRow({
  label = 'Tags',
  tags,
  onChange,
  disabled = false,
  suggestions = [],
}: {
  readonly label?: string;
  readonly tags: readonly string[];
  readonly onChange: (tags: readonly string[]) => void;
  readonly disabled?: boolean;
  readonly suggestions?: readonly string[];
}) {
  const id = useId();
  const listId = `${id}-list`;
  const [draft, setDraft] = useState('');
  const add = (): void => {
    const t = draft.trim();
    setDraft('');
    if (t === '' || tags.includes(t)) return;
    onChange([...tags, t]);
  };
  return (
    <Row label={label} htmlFor={id}>
      <div className={css.tags}>
        {tags.map((t) => (
          <span key={t} className={css.tag}>
            {t}
            <button
              type="button"
              className={css.tagRemove}
              aria-label={`Remove tag ${t}`}
              disabled={disabled}
              onClick={() => {
                onChange(tags.filter((x) => x !== t));
              }}
            >
              ×
            </button>
          </span>
        ))}
        <input
          id={id}
          className={css.input}
          list={listId}
          value={draft}
          disabled={disabled}
          placeholder="Add tag"
          aria-label={`Add ${label.toLowerCase()}`}
          onChange={(e) => {
            setDraft(e.currentTarget.value);
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ',') {
              e.preventDefault();
              add();
            } else if (e.key === 'Backspace' && draft === '' && tags.length > 0) onChange(tags.slice(0, -1));
          }}
          onBlur={add}
        />
        <datalist id={listId}>
          {suggestions
            .filter((s) => !tags.includes(s))
            .map((s) => (
              <option key={s} value={s} />
            ))}
        </datalist>
      </div>
    </Row>
  );
}
