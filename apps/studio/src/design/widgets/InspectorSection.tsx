import { type ReactNode, useId, useState } from 'react';

import * as css from './inspector.css';
import { cx, flag } from './types';

export interface InspectorSectionProps {
  /** Stable id: names the persisted collapse state (`lux.inspector.<id>`). */
  readonly id: string;
  readonly title: string;
  readonly defaultOpen?: boolean;
  /** Controls at the right of the header (status chip, reset, menu). */
  readonly actions?: ReactNode;
  readonly className?: string;
  readonly children: ReactNode;
}

const STORAGE_PREFIX = 'lux.inspector.';
/** Fallback when storage is unavailable (private mode, sandboxed iframes): per window session. */
const memory = new Map<string, boolean>();

/** Persisted open state of section `id`, or `fallback` when never toggled. */
export function readSectionOpen(id: string, fallback: boolean): boolean {
  const remembered = memory.get(id);
  if (remembered !== undefined) return remembered;
  try {
    const raw = window.localStorage.getItem(STORAGE_PREFIX + id);
    if (raw === '1') return true;
    if (raw === '0') return false;
  } catch {
    // Storage blocked: the in-memory map is the source.
  }
  return fallback;
}

export function writeSectionOpen(id: string, open: boolean): void {
  memory.set(id, open);
  try {
    window.localStorage.setItem(STORAGE_PREFIX + id, open ? '1' : '0');
  } catch {
    // Storage blocked or full: the in-memory map keeps it for this session.
  }
}

/**
 * Inspector group (07 §7.2 raised card, §9.3): a collapsible card with a
 * header (disclosure button with `aria-expanded`, title, actions) and a
 * two-column property grid of `PropertyRow`s. The open state is persisted per
 * section id, so every inspector reopens the way the operator left it.
 */
export function InspectorSection({
  id,
  title,
  defaultOpen = true,
  actions,
  className,
  children,
}: InspectorSectionProps): ReactNode {
  const [open, setOpen] = useState(() => readSectionOpen(id, defaultOpen));
  const bodyId = useId();
  const headingId = `${bodyId}-heading`;
  return (
    <section
      className={cx(css.section, className)}
      aria-labelledby={headingId}
      data-open={flag(open)}
      data-section={id}
    >
      <div className={css.header}>
        <button
          id={headingId}
          type="button"
          className={css.toggle}
          aria-expanded={open}
          aria-controls={bodyId}
          onClick={() => {
            const next = !open;
            setOpen(next);
            writeSectionOpen(id, next);
          }}
        >
          <span className={css.chevron} aria-hidden="true">
            ▸
          </span>
          <span className={css.title}>{title}</span>
        </button>
        {actions !== undefined && <div className={css.actions}>{actions}</div>}
      </div>
      <div id={bodyId} className={css.body} hidden={!open}>
        {children}
      </div>
    </section>
  );
}

export interface PropertyRowProps {
  readonly label: string;
  /** Id of the control the label names (accessible name via `<label htmlFor>`). */
  readonly htmlFor?: string;
  /** Short help under the control. */
  readonly hint?: string;
  readonly children: ReactNode;
}

/** One label / control pair of an inspector grid (spans both grid columns). */
export function PropertyRow({ label, htmlFor, hint, children }: PropertyRowProps): ReactNode {
  return (
    <div className={css.row}>
      {htmlFor === undefined ? (
        <span className={css.label} title={label}>
          {label}
        </span>
      ) : (
        <label className={css.label} htmlFor={htmlFor} title={label}>
          {label}
        </label>
      )}
      <div className={css.control}>
        {children}
        {hint !== undefined && <p className={css.hint}>{hint}</p>}
      </div>
    </div>
  );
}

/** Content spanning both columns of an inspector grid. */
export function PropertyWide({ children }: { readonly children: ReactNode }): ReactNode {
  return <div className={css.wide}>{children}</div>;
}
