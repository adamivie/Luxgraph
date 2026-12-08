/**
 * Problems list under the editor (07 §8.11, §21.4): every diagnostic of the
 * current text (reflect) and of the node's build (`shader.status`), errors
 * first, each with a severity glyph, code, `line:col` and message; a roving
 * tabindex listbox (arrow keys / Home / End move, Enter or click reveals the
 * span in the editor and focuses it). Count announced politely when it
 * changes.
 */

import { type KeyboardEvent, type ReactElement, useRef, useState } from 'react';

import { type Diagnostic, type Severity } from '@/gen/proto';
import { spanLabel } from '@/model';

import * as css from './shaderEditor.css';
import { SEVERITY_GLYPH, sortDiagnostics } from './diagnosticOrder';

export interface ShaderProblemsProps {
  readonly diagnostics: readonly Diagnostic[];
  readonly onReveal: (d: Diagnostic) => void;
  /** List shown (the header with the count always is). */
  readonly open: boolean;
  readonly onOpenChange: (open: boolean) => void;
  /** Id of the count line (the editor's `aria-describedby`). */
  readonly countId?: string;
}

const NOUN: Readonly<Record<Severity, readonly [string, string]>> = {
  Error: ['error', 'errors'],
  Warning: ['warning', 'warnings'],
  Info: ['note', 'notes'],
};

/** "2 errors, 1 warning" / "No problems". */
export function problemCount(diagnostics: readonly Diagnostic[]): string {
  const parts: string[] = [];
  for (const sev of ['Error', 'Warning', 'Info'] as const) {
    const n = diagnostics.filter((d) => d.severity === sev).length;
    if (n > 0) parts.push(`${String(n)} ${NOUN[sev][n === 1 ? 0 : 1]}`);
  }
  return parts.length === 0 ? 'No problems' : parts.join(', ');
}

function key(d: Diagnostic, i: number): string {
  return `${String(i)}:${d.code}:${d.span === undefined || d.span === null ? '-' : spanLabel(d.span)}`;
}

export function ShaderProblems({
  diagnostics,
  onReveal,
  open,
  onOpenChange,
  countId,
}: ShaderProblemsProps): ReactElement {
  const sorted = sortDiagnostics(diagnostics);
  const [active, setActive] = useState(0);
  const list = useRef<HTMLUListElement | null>(null);
  const current = Math.min(active, Math.max(0, sorted.length - 1));
  const count = problemCount(sorted);

  const move = (to: number): void => {
    const next = Math.max(0, Math.min(sorted.length - 1, to));
    setActive(next);
    const el = list.current?.querySelectorAll<HTMLElement>('[role="option"]')[next];
    el?.focus();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLUListElement>): void => {
    switch (e.key) {
      case 'ArrowDown':
        move(current + 1);
        break;
      case 'ArrowUp':
        move(current - 1);
        break;
      case 'Home':
        move(0);
        break;
      case 'End':
        move(sorted.length - 1);
        break;
      case 'Enter':
      case ' ': {
        const d = sorted[current];
        if (d !== undefined) onReveal(d);
        break;
      }
      default:
        return;
    }
    e.preventDefault();
  };

  // M1c-C1: nothing to list → one summary line, no toggle.
  if (sorted.length === 0)
    return (
      <div className={css.problems} data-empty="">
        <div className={css.problemsHeader}>
          <span className={css.problemsClean} aria-hidden="true">
            ✓
          </span>
          <span id={countId} aria-live="polite" data-testid="shader-problem-count">
            {count}
          </span>
        </div>
      </div>
    );

  return (
    <div className={css.problems}>
      <div className={css.problemsHeader}>
        <button
          type="button"
          className={css.problemsToggle}
          aria-expanded={open}
          onClick={() => {
            onOpenChange(!open);
          }}
        >
          {open ? '▾' : '▸'} Problems
        </button>
        <span id={countId} aria-live="polite" data-testid="shader-problem-count">
          {count}
        </span>
      </div>
      {open && (
        <ul ref={list} className={css.problemList} role="listbox" aria-label="Shader problems" onKeyDown={onKeyDown}>
          {sorted.map((d, i) => (
            <li
              key={key(d, i)}
              role="option"
              aria-selected={i === current}
              tabIndex={i === current ? 0 : -1}
              className={css.problem}
              data-severity={d.severity}
              onClick={() => {
                setActive(i);
                onReveal(d);
              }}
            >
              <span className={css.problemGlyph[d.severity]} aria-hidden="true">
                {SEVERITY_GLYPH[d.severity]}
              </span>
              <span className={css.problemCode}>
                {d.severity === 'Info' ? 'Note' : d.severity} {d.code}
              </span>
              <span className={css.problemAt}>{d.span === undefined || d.span === null ? '—' : spanLabel(d.span)}</span>
              <span className={css.problemMessage}>{d.message}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
