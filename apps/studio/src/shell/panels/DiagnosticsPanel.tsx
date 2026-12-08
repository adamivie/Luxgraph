/**
 * Diagnostics (07 §6.3, §21.3): the engine's current diagnostics plus this
 * window's rejected edits. Entries with a target reveal it.
 */

import { useStore } from 'zustand';
import { useShallow } from 'zustand/react/shallow';

import { Button } from '@/design';

import { errorMessage } from '../engine/requests';
import { downloadSnapshot, snapshotReadiness } from '../engine/snapshot';
import { useReveal, type RevealTarget } from '../reveal';
import { useServices } from '../services';
import * as ui from '../ui.css';
import * as css from './panels.css';

const SEVERITY_GLYPH = { Error: '✕', Warning: '▲', Info: 'ℹ' } as const;

/** The entity a document path belongs to, when the shell can show it. */
export function targetOf(path: string | null | undefined): RevealTarget | null {
  if (path === null || path === undefined) return null;
  const track = /^\/mixer\/tracks\/([^/]+)/.exec(path);
  if (track?.[1] !== undefined) return { k: 'track', id: track[1] };
  const ctl = /^\/stage\/controllers\/([^/]+)/.exec(path);
  if (ctl?.[1] !== undefined) return { k: 'controller', id: ctl[1] };
  // A node of a document graph (M1c-B2 panels agent): the node inspector + editor.
  const node = /^\/graphs\/([^/]+)\/nodes\/([^/]+)/.exec(path);
  if (node?.[1] !== undefined && node[2] !== undefined) return { k: 'node', id: node[2], graph: node[1] };
  const graph = /^\/graphs\/([^/]+)/.exec(path);
  if (graph?.[1] !== undefined) return { k: 'graph', id: graph[1] };
  return null;
}

/** "Download document snapshot" (W1): the mirror as JSON, for support; disabled with the reason while edits are in flight. */
function SnapshotButton() {
  const { store, toasts } = useServices();
  const readiness = useStore(
    store,
    useShallow((s) => {
      const r = snapshotReadiness(s);
      return { ok: r.ok, reason: r.ok ? null : r.reason };
    }),
  );
  return (
    <Button
      size="compact"
      disabled={!readiness.ok}
      title={readiness.reason ?? 'Save the document this window has as luxgraph-doc-rev<rev>.json'}
      onClick={() => {
        const r = downloadSnapshot(store.getState());
        if ('file' in r) toasts.push({ severity: 'info', message: `Saved ${r.file}.`, key: 'snapshot' });
      }}
    >
      Download document snapshot
    </Button>
  );
}

export function DiagnosticsPanel() {
  const { store } = useServices();
  const items = useStore(store, (s) => s.diag.items);
  const editErrors = useStore(store, (s) => s.doc.errors);
  const dismiss = useStore(store, (s) => s.dismissEditError);
  const reveal = useReveal();
  const total = items.length + editErrors.length;

  return (
    <div className={css.panel}>
      <div className={css.toolbar}>
        <span className={ui.muted}>
          {total === 0 ? 'No problems' : `${String(total)} ${total === 1 ? 'problem' : 'problems'}`}
        </span>
        <span className={ui.spacer} />
        <SnapshotButton />
      </div>
      <div className={ui.scroll}>
        {total === 0 ? (
          <p className={css.hint}>The engine reports compile, validation and device problems here.</p>
        ) : (
          <ul className={ui.list} aria-label="Diagnostics">
            {editErrors.map((e) => (
              <li key={`edit-${String(e.seq)}`} className={ui.row}>
                <span className={css.severity} data-severity="Error" aria-label="Error">
                  {SEVERITY_GLYPH.Error}
                </span>
                <span className={css.diagText}>
                  <span>{errorMessage(e.error, e.label)}</span>
                  <span className={css.code}>rejected edit</span>
                </span>
                <span className={ui.spacer} />
                <Button
                  size="compact"
                  onClick={() => {
                    dismiss(e.seq);
                  }}
                >
                  Dismiss
                </Button>
              </li>
            ))}
            {items.map((d, i) => {
              const target = targetOf(d.target);
              const body = (
                <>
                  <span className={css.severity} data-severity={d.severity} aria-label={d.severity}>
                    {SEVERITY_GLYPH[d.severity]}
                  </span>
                  <span className={css.diagText}>
                    <span>{d.message}</span>
                    <span className={css.code}>
                      {d.code}
                      {d.target === null || d.target === undefined ? '' : ` · ${d.target}`}
                    </span>
                  </span>
                </>
              );
              return (
                <li key={`${d.code}-${String(i)}`}>
                  {target === null ? (
                    <span className={ui.listRow}>{body}</span>
                  ) : (
                    <button
                      type="button"
                      className={ui.listRow}
                      onClick={() => {
                        reveal(target);
                      }}
                    >
                      {body}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </div>
  );
}
