/**
 * History (07 §6.3): the engine's undo history (`history.list`), refreshed on
 * every `history.changed`; undo/redo and jump-to-entry go through the engine.
 */

import { useEffect, useState } from 'react';
import { useStore } from 'zustand';

import { Button } from '@/design';

import { useActionCtx, useRunAction } from '../commands/useActions';
import { hostRequest, reported } from '../engine/calls';
import { engine, errorMessage, type HistoryEntry } from '../engine/requests';
import { useServices } from '../services';
import * as ui from '../ui.css';
import * as css from './panels.css';

function timeOf(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '';
  const d = new Date(ms);
  const pad = (n: number): string => String(n).padStart(2, '0');
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

export function HistoryPanel() {
  const services = useServices();
  const { store, host, toasts } = services;
  const historySlice = useStore(store, (s) => s.history);
  const rev = useStore(store, (s) => s.doc.rev);
  const ctx = useActionCtx();
  const run = useRunAction();
  // Newest first, as `history.list` returns it: the redo stack, then the applied entries (`UndoStack::list`).
  const [entries, setEntries] = useState<readonly HistoryEntry[]>([]);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!ctx.connected) return;
    let cancelled = false;
    engine.historyList(hostRequest(host)).then(
      (list) => {
        if (cancelled) return;
        setEntries(list);
        setError(null);
      },
      (err: unknown) => {
        if (!cancelled) setError(errorMessage(err, 'Load history'));
      },
    );
    return () => {
      cancelled = true;
    };
  }, [host, ctx.connected, historySlice, rev]);

  const jump = (entry: HistoryEntry): void => {
    void reported(toasts, `Jump to "${entry.label}"`, () => engine.historyJump(hostRequest(host), entry.id));
  };

  return (
    <div className={css.panel}>
      <div className={css.toolbar}>
        <Button
          size="compact"
          disabled={!ctx.connected || !ctx.canUndo}
          onClick={() => {
            run('edit.undo');
          }}
        >
          Undo
        </Button>
        <Button
          size="compact"
          disabled={!ctx.connected || !ctx.canRedo}
          onClick={() => {
            run('edit.redo');
          }}
        >
          Redo
        </Button>
        <span className={ui.spacer} />
        <span className={ui.muted}>{historySlice.topLabel === null ? '' : `Last: ${historySlice.topLabel}`}</span>
      </div>
      <div className={ui.scroll}>
        {!ctx.connected ? (
          <p className={css.hint}>History is kept by the engine; connect to see it.</p>
        ) : error !== null ? (
          <p className={ui.fieldError}>{error}</p>
        ) : entries.length === 0 ? (
          <p className={css.hint}>Nothing to undo yet. Every edit from any client appears here.</p>
        ) : (
          <ul className={ui.list} aria-label="Undo history">
            {entries.map((e) => (
              <li key={e.id}>
                <button
                  type="button"
                  className={ui.listRow}
                  data-dim={e.redo || undefined}
                  aria-label={`${e.redo ? 'Redo to' : 'Revert to'} ${e.label}`}
                  onClick={() => {
                    jump(e);
                  }}
                >
                  <span className={ui.truncate}>{e.label}</span>
                  <span className={css.rowMeta}>
                    {e.origin.user ?? e.origin.kind} {timeOf(e.at_ms)}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
